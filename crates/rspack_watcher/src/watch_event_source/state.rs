#[cfg(feature = "testing")]
use std::sync::Arc;
use std::sync::{
  Mutex,
  atomic::{AtomicBool, Ordering},
};

use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
#[cfg(any(unix, feature = "testing"))]
use rspack_util::fx_hash::FxHashMap;

use crate::watcher_manager::{normalize_dir_path, os_dir_path};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum WatchBackendMode {
  NonRecursivePerDir,
  RecursiveRoots,
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(super) const DEFAULT_MODE: WatchBackendMode = WatchBackendMode::NonRecursivePerDir;
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(super) const DEFAULT_MODE: WatchBackendMode = WatchBackendMode::RecursiveRoots;

#[cfg(feature = "testing")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchOp {
  Watch(InternedPath, RecursiveMode),
  Unwatch(InternedPath),
}

#[cfg(feature = "testing")]
#[derive(Default)]
pub struct MockBackend {
  ops: Mutex<Vec<WatchOp>>,
  fail_on: Mutex<InternedPathMap<(std::io::ErrorKind, String)>>,
  max_watches: Mutex<Option<usize>>,
  active_paths: Mutex<InternedPathSet>,
  mock_inodes: Mutex<InternedPathMap<(u64, u64)>>,
}

#[cfg(feature = "testing")]
impl MockBackend {
  pub fn take_ops(&self) -> Vec<WatchOp> {
    std::mem::take(&mut *self.ops.lock().expect("mock ops poisoned"))
  }

  pub fn fail_watch(&self, path: InternedPath, kind: std::io::ErrorKind, msg: impl Into<String>) {
    let mut fail = self.fail_on.lock().expect("fail_on");
    fail.insert(normalize_dir_path(&path), (kind, msg.into()));
  }

  pub fn clear_fail(&self, path: &InternedPath) {
    let mut fail = self.fail_on.lock().expect("fail_on");
    fail.remove(&normalize_dir_path(path));
  }

  pub fn set_quota(&self, limit: Option<usize>) {
    *self.max_watches.lock().expect("max_watches") = limit;
  }

  pub fn set_inode(&self, path: InternedPath, dev: u64, ino: u64) {
    self
      .mock_inodes
      .lock()
      .expect("mock_inodes")
      .insert(normalize_dir_path(&path), (dev, ino));
  }

  pub fn clear_inode(&self, path: &InternedPath) {
    self
      .mock_inodes
      .lock()
      .expect("mock_inodes")
      .remove(&normalize_dir_path(path));
  }
}

pub(super) enum WatchBackend {
  Notify(Option<RecommendedWatcher>),
  #[cfg(feature = "testing")]
  Noop,
  #[cfg(feature = "testing")]
  Mock(Arc<MockBackend>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InodeLookup {
  #[cfg(any(unix, feature = "testing"))]
  Inode(u64, u64),
  PathOnly,
  Missing,
}

impl WatchBackend {
  pub(super) fn resolve_inode(&self, _dir: &InternedPath, mode: RecursiveMode) -> InodeLookup {
    if mode == RecursiveMode::Recursive {
      return InodeLookup::PathOnly;
    }
    match self {
      Self::Notify(_) => {
        #[cfg(unix)]
        {
          use std::os::unix::fs::MetadataExt;
          match std::fs::metadata(os_dir_path(_dir)) {
            Ok(meta) => InodeLookup::Inode(meta.dev(), meta.ino()),
            Err(_) => InodeLookup::Missing,
          }
        }
        #[cfg(not(unix))]
        {
          InodeLookup::PathOnly
        }
      }
      #[cfg(feature = "testing")]
      Self::Mock(m) => {
        let norm = normalize_dir_path(_dir);
        if let Some(&(dev, ino)) = m.mock_inodes.lock().expect("mock_inodes").get(&norm) {
          InodeLookup::Inode(dev, ino)
        } else {
          InodeLookup::PathOnly
        }
      }
      #[cfg(feature = "testing")]
      Self::Noop => InodeLookup::PathOnly,
    }
  }

  pub(super) fn watch(&mut self, path: &InternedPath, mode: RecursiveMode) -> notify::Result<()> {
    match self {
      Self::Notify(Some(w)) => w.watch(&os_dir_path(path), mode),
      #[cfg(feature = "testing")]
      Self::Mock(m) => {
        let norm = normalize_dir_path(path);
        if let Some((kind, msg)) = m.fail_on.lock().expect("fail_on").get(&norm).cloned() {
          return Err(notify::Error::io(std::io::Error::new(kind, msg)));
        }
        let mut active = m.active_paths.lock().expect("active_paths");
        if let Some(limit) = *m.max_watches.lock().expect("max_watches")
          && !active.contains(&norm)
          && active.len() >= limit
        {
          return Err(notify::Error::new(notify::ErrorKind::MaxFilesWatch));
        }
        active.insert(norm.clone());
        drop(active);
        m.ops.lock().expect("ops").push(WatchOp::Watch(norm, mode));
        Ok(())
      }
      _ => Ok(()),
    }
  }

  pub(super) fn unwatch(&mut self, path: &InternedPath) {
    match self {
      Self::Notify(Some(w)) => {
        if let Err(e) = w.unwatch(&os_dir_path(path))
          && !matches!(e.kind, notify::ErrorKind::WatchNotFound)
        {
          tracing::warn!(target: "rspack_watcher::watch_event_source", path = ?path, "failed to unwatch stale path: {e:?}");
        }
      }
      #[cfg(feature = "testing")]
      Self::Mock(m) => {
        let norm = normalize_dir_path(path);
        m.active_paths.lock().expect("active_paths").remove(&norm);
        m.ops.lock().expect("ops").push(WatchOp::Unwatch(norm));
      }
      _ => {}
    }
  }

  #[allow(irrefutable_let_patterns)]
  pub(super) fn close(&mut self) {
    if let Self::Notify(w) = self {
      drop(w.take());
    }
  }
}

#[derive(Debug, Clone)]
pub(super) struct PhysicalWatch {
  #[cfg(any(unix, feature = "testing"))]
  pub(super) inode: Option<(u64, u64)>,
  pub(super) mode: RecursiveMode,
  pub(super) watched_path: InternedPath,
  pub(super) logical_dirs: InternedPathSet,
  pub(super) total_refs: usize,
}

#[derive(Default)]
pub(super) struct InvalidatedPaths {
  pub(super) paths: InternedPathSet,
  pub(super) all: bool,
}

impl InvalidatedPaths {
  pub(super) fn mark_all(&mut self) {
    self.all = true;
    self.paths.clear();
  }
}

#[derive(Default)]
pub(super) struct AliasRoutes {
  active: AtomicBool,
  map: Mutex<InternedPathMap<InternedPathSet>>,
}

impl AliasRoutes {
  #[inline]
  pub(super) fn is_active(&self) -> bool {
    self.active.load(Ordering::Acquire)
  }

  pub(super) fn sync_from(&self, state: &WatchState) {
    let mut map = self.map.lock().expect("alias routes poisoned");
    map.clear();
    for pw in state.physical_watches.iter().flatten() {
      if pw.logical_dirs.len() > 1
        || (!pw.logical_dirs.is_empty() && !pw.logical_dirs.contains(&pw.watched_path))
      {
        map.insert(pw.watched_path.clone(), pw.logical_dirs.clone());
      }
    }
    self.active.store(!map.is_empty(), Ordering::Release);
  }

  #[inline(never)]
  pub(super) fn expand(&self, path: InternedPath) -> Vec<InternedPath> {
    let map = self.map.lock().expect("alias routes poisoned");
    let norm_self = normalize_dir_path(&path);
    if let Some(aliases) = map.get(&norm_self) {
      let mut out = Vec::with_capacity(aliases.len());
      for alias in aliases {
        out.push(alias.clone());
      }
      return out;
    }
    if let (Some(parent), Some(file_name)) = (path.parent(), path.file_name()) {
      let parent_norm = normalize_dir_path(&InternedPath::from(parent));
      if let Some(aliases) = map.get(&parent_norm) {
        let mut out = Vec::with_capacity(aliases.len());
        for alias in aliases {
          out.push(InternedPath::from(alias.as_path().join(file_name)));
        }
        return out;
      }
    }
    vec![path]
  }
}

#[derive(Default)]
pub(super) struct WatchState {
  pub(super) logical_to_slot: InternedPathMap<usize>,
  pub(super) logical_refs: InternedPathMap<usize>,
  pub(super) physical_watches: Vec<Option<PhysicalWatch>>,
  pub(super) watched_path_to_slot: InternedPathMap<usize>,
  #[cfg(any(unix, feature = "testing"))]
  pub(super) inode_to_slot: FxHashMap<(u64, u64), usize>,
  pub(super) subscription_targets: InternedPathMap<InternedPath>,
  pub(super) anchor_roots: InternedPathMap<InternedPath>,
  pub(super) anchor_dirs: InternedPathMap<InternedPathSet>,
  pub(super) anchor_children: InternedPathMap<InternedPathSet>,
  pub(super) symlink_dependent_paths: InternedPathSet,
  pub(super) context_subdirs: InternedPathSet,
  #[cfg(any(feature = "testing", target_os = "macos", target_os = "windows"))]
  pub(super) recursive_dir_refs: InternedPathMap<usize>,
}

impl WatchState {
  fn alloc_slot(&mut self, pw: PhysicalWatch) -> usize {
    if let Some(slot) = self.physical_watches.iter().position(Option::is_none) {
      self.physical_watches[slot] = Some(pw);
      slot
    } else {
      let slot = self.physical_watches.len();
      self.physical_watches.push(Some(pw));
      slot
    }
  }

  pub(super) fn set_anchor_chain(
    &mut self,
    target: &InternedPath,
    root: InternedPath,
    dirs: InternedPathSet,
  ) {
    self.clear_anchor_chain(target);
    for dir in &dirs {
      self
        .anchor_children
        .entry(dir.clone())
        .or_default()
        .insert(target.clone());
    }
    self.anchor_roots.insert(target.clone(), root);
    self.anchor_dirs.insert(target.clone(), dirs);
  }

  pub(super) fn clear_anchor_chain(&mut self, target: &InternedPath) {
    self.anchor_roots.remove(target);
    if let Some(old_dirs) = self.anchor_dirs.remove(target) {
      for dir in &old_dirs {
        if let Some(children) = self.anchor_children.get_mut(dir)
          && children.remove(target)
          && children.is_empty()
        {
          self.anchor_children.remove(dir);
        }
      }
    }
  }

  pub(super) fn held_dirs_for(&self, target: &InternedPath) -> Vec<InternedPath> {
    if let Some(dirs) = self.anchor_dirs.get(target) {
      return dirs.iter().cloned().collect();
    }
    if let Some(dir) = self.subscription_targets.get(target) {
      return vec![dir.clone()];
    }
    Vec::new()
  }

  pub(super) fn adjust_logical_ref(&mut self, dir: &InternedPath, delta: isize) {
    let prev = self.logical_refs.get(dir).copied().unwrap_or(0);
    let next = prev.saturating_add_signed(delta);
    let actual_delta = (next as isize) - (prev as isize);
    if next == 0 {
      self.logical_refs.remove(dir);
    } else {
      self.logical_refs.insert(dir.clone(), next);
    }
    if actual_delta != 0
      && let Some(&slot) = self.logical_to_slot.get(dir)
      && let Some(pw) = self.physical_watches[slot].as_mut()
    {
      pw.total_refs = pw.total_refs.saturating_add_signed(actual_delta);
    }
  }

  #[cfg(any(feature = "testing", target_os = "macos", target_os = "windows"))]
  pub(super) fn adjust_recursive_ref(&mut self, dir: &InternedPath, delta: isize) {
    let next = (self.recursive_dir_refs.get(dir).copied().unwrap_or(0) as isize) + delta;
    if next <= 0 {
      self.recursive_dir_refs.remove(dir);
    } else {
      self.recursive_dir_refs.insert(dir.clone(), next as usize);
    }
  }
}

pub(super) struct WatchInner {
  pub(super) backend: WatchBackend,
  pub(super) state: WatchState,
}

impl WatchInner {
  pub(super) fn lookup_slot(&self, dir: &InternedPath, lookup: InodeLookup) -> Option<usize> {
    match lookup {
      #[cfg(any(unix, feature = "testing"))]
      InodeLookup::Inode(dev, ino) => self.state.inode_to_slot.get(&(dev, ino)).copied(),
      InodeLookup::PathOnly => self.state.watched_path_to_slot.get(dir).copied(),
      InodeLookup::Missing => None,
    }
  }

  pub(super) fn ensure_logical_watch(
    &mut self,
    dir: &InternedPath,
    mode: RecursiveMode,
  ) -> notify::Result<()> {
    let lookup = self.backend.resolve_inode(dir, mode);
    if lookup == InodeLookup::Missing {
      return self.backend.watch(dir, mode);
    }
    let current_slot = self.lookup_slot(dir, lookup);
    let old_slot = self.state.logical_to_slot.get(dir).copied();

    if let (Some(os), Some(cs)) = (old_slot, current_slot)
      && os == cs
      && self.state.physical_watches[cs]
        .as_ref()
        .is_some_and(|pw| pw.mode == mode)
    {
      return Ok(());
    }

    let existing_refs = self.state.logical_refs.get(dir).copied().unwrap_or(0);
    if let Some(cs) = current_slot
      && self.state.physical_watches[cs]
        .as_ref()
        .is_some_and(|pw| pw.mode == mode)
    {
      if let Some(os) = old_slot {
        self.detach_logical_from_slot(dir, os, existing_refs);
      }
      self.state.logical_to_slot.insert(dir.clone(), cs);
      let pw = self.state.physical_watches[cs]
        .as_mut()
        .expect("slot checked above");
      if pw.logical_dirs.insert(dir.clone()) {
        pw.total_refs += existing_refs;
      }
      return Ok(());
    }

    if let Some(occupant) = self.state.watched_path_to_slot.get(dir).copied()
      && Some(occupant) != current_slot
    {
      self.vacate_watched_path(dir, occupant, old_slot == Some(occupant), existing_refs);
    }

    self.backend.watch(dir, mode)?;

    if let Some(os) = old_slot
      && self.state.logical_to_slot.get(dir) == Some(&os)
      && Some(os) != current_slot
    {
      self.detach_logical_from_slot(dir, os, existing_refs);
    }

    if let Some(cs) = current_slot
      && let Some(pw) = self.state.physical_watches[cs].as_mut()
    {
      let prev_path = pw.watched_path.clone();
      if prev_path != *dir {
        self.state.watched_path_to_slot.remove(&prev_path);
        pw.watched_path = dir.clone();
        self.state.watched_path_to_slot.insert(dir.clone(), cs);
      }
      pw.mode = mode;
      if pw.logical_dirs.insert(dir.clone()) {
        pw.total_refs += existing_refs;
      }
      self.state.logical_to_slot.insert(dir.clone(), cs);
      return Ok(());
    }

    let mut logical_dirs = InternedPathSet::default();
    logical_dirs.insert(dir.clone());
    #[cfg(any(unix, feature = "testing"))]
    let inode = match lookup {
      InodeLookup::Inode(dev, ino) => Some((dev, ino)),
      _ => None,
    };
    let slot = self.state.alloc_slot(PhysicalWatch {
      #[cfg(any(unix, feature = "testing"))]
      inode,
      mode,
      watched_path: dir.clone(),
      logical_dirs,
      total_refs: existing_refs,
    });
    self.state.logical_to_slot.insert(dir.clone(), slot);
    self.state.watched_path_to_slot.insert(dir.clone(), slot);
    #[cfg(any(unix, feature = "testing"))]
    if let Some(ino) = inode {
      self.state.inode_to_slot.insert(ino, slot);
    }
    Ok(())
  }

  #[inline(never)]
  fn drop_slot(&mut self, slot: usize, clear_refs: bool) {
    let Some(pw) = self.state.physical_watches[slot].take() else {
      return;
    };
    self.backend.unwatch(&pw.watched_path);
    self.state.watched_path_to_slot.remove(&pw.watched_path);
    #[cfg(any(unix, feature = "testing"))]
    if let Some(ino) = pw.inode {
      self.state.inode_to_slot.remove(&ino);
    }
    for dir in pw.logical_dirs {
      self.state.logical_to_slot.remove(&dir);
      if clear_refs {
        self.state.logical_refs.remove(&dir);
      }
    }
  }

  #[inline(never)]
  fn detach_logical_from_slot(&mut self, dir: &InternedPath, slot: usize, existing_refs: usize) {
    self.state.logical_to_slot.remove(dir);
    let should_drop = if let Some(pw) = self.state.physical_watches[slot].as_mut() {
      if pw.logical_dirs.remove(dir) {
        pw.total_refs = pw.total_refs.saturating_sub(existing_refs);
      }
      pw.total_refs == 0 && pw.logical_dirs.is_empty()
    } else {
      false
    };
    if should_drop {
      self.drop_slot(slot, false);
    }
  }

  #[inline(never)]
  fn vacate_watched_path(
    &mut self,
    dir: &InternedPath,
    occupant: usize,
    is_same_logical: bool,
    existing_refs: usize,
  ) {
    if is_same_logical {
      self.state.logical_to_slot.remove(dir);
    }
    let Some(pw) = self.state.physical_watches[occupant].as_mut() else {
      self.state.watched_path_to_slot.remove(dir);
      return;
    };
    if is_same_logical && pw.logical_dirs.remove(dir) {
      pw.total_refs = pw.total_refs.saturating_sub(existing_refs);
    }
    let old_mode = pw.mode;
    let replacement = pw.logical_dirs.iter().next().cloned();
    self.backend.unwatch(dir);
    self.state.watched_path_to_slot.remove(dir);

    if let Some(replacement_path) = replacement {
      if let Err(err) = self.backend.watch(&replacement_path, old_mode) {
        tracing::warn!(
          target: "rspack_watcher::watch_event_source",
          path = ?replacement_path,
          "failed to migrate surviving alias watch: {err:?}",
        );
        if let Some(removed) = self.state.physical_watches[occupant].take() {
          #[cfg(any(unix, feature = "testing"))]
          if let Some(ino) = removed.inode {
            self.state.inode_to_slot.remove(&ino);
          }
          for alias in removed.logical_dirs {
            self.state.logical_to_slot.remove(&alias);
          }
        }
      } else if let Some(pw) = self.state.physical_watches[occupant].as_mut() {
        pw.watched_path = replacement_path.clone();
        self
          .state
          .watched_path_to_slot
          .insert(replacement_path, occupant);
      }
    } else if let Some(_removed) = self.state.physical_watches[occupant].take() {
      #[cfg(any(unix, feature = "testing"))]
      if let Some(ino) = _removed.inode {
        self.state.inode_to_slot.remove(&ino);
      }
    }
  }

  pub(super) fn reclaim_slot(&mut self, slot: usize) {
    self.drop_slot(slot, true);
  }

  pub(super) fn unwatch_zero_refs(&mut self) {
    let mut zero_logical = Vec::new();
    for dir in self.state.logical_to_slot.keys() {
      if self.state.logical_refs.get(dir).copied().unwrap_or(0) == 0 {
        zero_logical.push(dir.clone());
      }
    }
    for dir in zero_logical {
      if let Some(slot) = self.state.logical_to_slot.remove(&dir)
        && let Some(pw) = self.state.physical_watches[slot].as_mut()
      {
        pw.logical_dirs.remove(&dir);
      }
      self.state.logical_refs.remove(&dir);
    }

    for slot in 0..self.state.physical_watches.len() {
      if self.state.physical_watches[slot]
        .as_ref()
        .is_some_and(|pw| pw.total_refs == 0)
      {
        self.drop_slot(slot, false);
      }
    }
  }
}
