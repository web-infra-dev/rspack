#[cfg(feature = "testing")]
use std::sync::Arc;
use std::sync::{
  Mutex,
  atomic::{AtomicBool, Ordering},
};

use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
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

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum PhysicalDirId {
  #[cfg(any(unix, feature = "testing"))]
  Inode {
    dev: u64,
    ino: u64,
  },
  Path(InternedPath),
}

impl WatchBackend {
  pub(super) fn resolve_physical_id(
    &self,
    dir: &InternedPath,
    mode: RecursiveMode,
  ) -> Option<PhysicalDirId> {
    if mode == RecursiveMode::Recursive {
      return Some(PhysicalDirId::Path(dir.clone()));
    }
    match self {
      Self::Notify(_) => {
        #[cfg(unix)]
        {
          use std::os::unix::fs::MetadataExt;
          match std::fs::metadata(os_dir_path(dir)) {
            Ok(meta) => Some(PhysicalDirId::Inode {
              dev: meta.dev(),
              ino: meta.ino(),
            }),
            Err(_) => None,
          }
        }
        #[cfg(not(unix))]
        {
          Some(PhysicalDirId::Path(dir.clone()))
        }
      }
      #[cfg(feature = "testing")]
      Self::Mock(m) => {
        let norm = normalize_dir_path(dir);
        if let Some(&(dev, ino)) = m.mock_inodes.lock().expect("mock_inodes").get(&norm) {
          Some(PhysicalDirId::Inode { dev, ino })
        } else {
          Some(PhysicalDirId::Path(norm))
        }
      }
      #[cfg(feature = "testing")]
      Self::Noop => Some(PhysicalDirId::Path(dir.clone())),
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
  pub(super) mode: RecursiveMode,
  pub(super) watched_path: InternedPath,
  pub(super) logical_dirs: InternedPathSet,
  pub(super) total_refs: usize,
}

#[derive(Debug, Clone)]
pub(super) struct AnchorChain {
  pub(super) root_anchor: InternedPath,
  pub(super) watched_dirs: Vec<InternedPath>,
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
  map: Mutex<InternedPathMap<Vec<InternedPath>>>,
}

impl AliasRoutes {
  pub(super) fn sync_from(&self, state: &WatchState) {
    let mut map = self.map.lock().expect("alias routes poisoned");
    map.clear();
    for pw in state.physical_watches.values() {
      if pw.logical_dirs.len() > 1
        || (!pw.logical_dirs.is_empty() && !pw.logical_dirs.contains(&pw.watched_path))
      {
        map.insert(
          pw.watched_path.clone(),
          pw.logical_dirs.iter().cloned().collect(),
        );
      }
    }
    self.active.store(!map.is_empty(), Ordering::Release);
  }

  pub(super) fn expand(&self, path: InternedPath) -> Vec<InternedPath> {
    if !self.active.load(Ordering::Acquire) {
      return vec![path];
    }
    let map = self.map.lock().expect("alias routes poisoned");
    let norm_self = normalize_dir_path(&path);
    if let Some(aliases) = map.get(&norm_self) {
      return aliases.clone();
    }
    if let (Some(parent), Some(file_name)) = (path.parent(), path.file_name()) {
      let parent_norm = normalize_dir_path(&InternedPath::from(parent));
      if let Some(aliases) = map.get(&parent_norm) {
        return aliases
          .iter()
          .map(|alias| InternedPath::from(alias.as_path().join(file_name)))
          .collect();
      }
    }
    vec![path]
  }
}

#[derive(Default)]
pub(super) struct WatchState {
  pub(super) logical_to_physical: InternedPathMap<PhysicalDirId>,
  pub(super) logical_refs: InternedPathMap<usize>,
  pub(super) physical_watches: FxHashMap<PhysicalDirId, PhysicalWatch>,
  pub(super) watched_path_to_id: InternedPathMap<PhysicalDirId>,
  pub(super) subscription_targets: InternedPathMap<Option<InternedPath>>,
  pub(super) anchored_chains: InternedPathMap<AnchorChain>,
  pub(super) anchor_children: InternedPathMap<InternedPathSet>,
  pub(super) symlink_dependent_paths: InternedPathSet,
  pub(super) context_subdirs: InternedPathSet,
  pub(super) recursive_dir_refs: InternedPathMap<usize>,
}

impl WatchState {
  pub(super) fn set_anchor_chain(&mut self, target: &InternedPath, chain: AnchorChain) {
    self.clear_anchor_chain(target);
    for dir in &chain.watched_dirs {
      self
        .anchor_children
        .entry(dir.clone())
        .or_default()
        .insert(target.clone());
    }
    self.anchored_chains.insert(target.clone(), chain);
  }

  pub(super) fn clear_anchor_chain(&mut self, target: &InternedPath) -> Option<AnchorChain> {
    let old = self.anchored_chains.remove(target)?;
    for dir in &old.watched_dirs {
      if let Some(children) = self.anchor_children.get_mut(dir)
        && children.remove(target)
        && children.is_empty()
      {
        self.anchor_children.remove(dir);
      }
    }
    Some(old)
  }

  pub(super) fn held_dirs_for(&self, target: &InternedPath) -> Vec<InternedPath> {
    if let Some(chain) = self.anchored_chains.get(target) {
      return chain.watched_dirs.clone();
    }
    if let Some(Some(dir)) = self.subscription_targets.get(target) {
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
      && let Some(id) = self.logical_to_physical.get(dir)
      && let Some(pw) = self.physical_watches.get_mut(id)
    {
      pw.total_refs = pw.total_refs.saturating_add_signed(actual_delta);
    }
  }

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
  pub(super) fn ensure_logical_watch(
    &mut self,
    dir: &InternedPath,
    mode: RecursiveMode,
  ) -> notify::Result<()> {
    let Some(current_id) = self.backend.resolve_physical_id(dir, mode) else {
      return self.backend.watch(dir, mode);
    };

    if let Some(old_id) = self.state.logical_to_physical.get(dir)
      && *old_id == current_id
      && self
        .state
        .physical_watches
        .get(&current_id)
        .is_some_and(|pw| pw.mode == mode)
    {
      return Ok(());
    }

    let existing_refs = self.state.logical_refs.get(dir).copied().unwrap_or(0);
    let old_id = self.state.logical_to_physical.get(dir).cloned();

    if let Some(pw) = self.state.physical_watches.get(&current_id)
      && pw.mode == mode
    {
      if let Some(ref prev_id) = old_id {
        self.detach_logical_from_physical(dir, prev_id, existing_refs);
      }
      self
        .state
        .logical_to_physical
        .insert(dir.clone(), current_id.clone());
      let pw = self
        .state
        .physical_watches
        .get_mut(&current_id)
        .expect("physical watch checked above");
      if pw.logical_dirs.insert(dir.clone()) {
        pw.total_refs += existing_refs;
      }
      return Ok(());
    }

    if let Some(occupant_id) = self.state.watched_path_to_id.get(dir).cloned()
      && occupant_id != current_id
    {
      self.vacate_watched_path(
        dir,
        &occupant_id,
        old_id.as_ref() == Some(&occupant_id),
        existing_refs,
      );
    }

    self.backend.watch(dir, mode)?;

    if let Some(ref prev_id) = old_id
      && self.state.logical_to_physical.get(dir) == Some(prev_id)
    {
      self.detach_logical_from_physical(dir, prev_id, existing_refs);
    }

    self
      .state
      .logical_to_physical
      .insert(dir.clone(), current_id.clone());
    if let Some(pw) = self.state.physical_watches.get_mut(&current_id) {
      let prev_path = pw.watched_path.clone();
      if prev_path != *dir {
        self.state.watched_path_to_id.remove(&prev_path);
        pw.watched_path = dir.clone();
        self
          .state
          .watched_path_to_id
          .insert(dir.clone(), current_id.clone());
      }
      pw.mode = mode;
      if pw.logical_dirs.insert(dir.clone()) {
        pw.total_refs += existing_refs;
      }
    } else {
      let mut logical_dirs = InternedPathSet::default();
      logical_dirs.insert(dir.clone());
      self.state.physical_watches.insert(
        current_id.clone(),
        PhysicalWatch {
          mode,
          watched_path: dir.clone(),
          logical_dirs,
          total_refs: existing_refs,
        },
      );
      self
        .state
        .watched_path_to_id
        .insert(dir.clone(), current_id);
    }
    Ok(())
  }

  fn detach_logical_from_physical(
    &mut self,
    dir: &InternedPath,
    prev_id: &PhysicalDirId,
    existing_refs: usize,
  ) {
    self.state.logical_to_physical.remove(dir);
    let mut should_unwatch = None;
    if let Some(pw) = self.state.physical_watches.get_mut(prev_id) {
      if pw.logical_dirs.remove(dir) {
        pw.total_refs = pw.total_refs.saturating_sub(existing_refs);
      }
      if pw.total_refs == 0 && pw.logical_dirs.is_empty() {
        should_unwatch = Some(pw.watched_path.clone());
      }
    }
    if let Some(watched_path) = should_unwatch {
      self.backend.unwatch(&watched_path);
      self.state.watched_path_to_id.remove(&watched_path);
      self.state.physical_watches.remove(prev_id);
    }
  }

  fn vacate_watched_path(
    &mut self,
    dir: &InternedPath,
    occupant_id: &PhysicalDirId,
    is_same_logical: bool,
    existing_refs: usize,
  ) {
    if is_same_logical {
      self.state.logical_to_physical.remove(dir);
    }
    let Some(pw) = self.state.physical_watches.get_mut(occupant_id) else {
      self.state.watched_path_to_id.remove(dir);
      return;
    };
    if is_same_logical && pw.logical_dirs.remove(dir) {
      pw.total_refs = pw.total_refs.saturating_sub(existing_refs);
    }
    let old_mode = pw.mode;
    let replacement = pw.logical_dirs.iter().next().cloned();
    self.backend.unwatch(dir);
    self.state.watched_path_to_id.remove(dir);

    if let Some(replacement_path) = replacement {
      if let Err(err) = self.backend.watch(&replacement_path, old_mode) {
        tracing::warn!(
          target: "rspack_watcher::watch_event_source",
          path = ?replacement_path,
          "failed to migrate surviving alias watch: {err:?}",
        );
        if let Some(removed) = self.state.physical_watches.remove(occupant_id) {
          for alias in removed.logical_dirs {
            self.state.logical_to_physical.remove(&alias);
          }
        }
      } else if let Some(pw) = self.state.physical_watches.get_mut(occupant_id) {
        pw.watched_path = replacement_path.clone();
        self
          .state
          .watched_path_to_id
          .insert(replacement_path, occupant_id.clone());
      }
    } else {
      self.state.physical_watches.remove(occupant_id);
    }
  }

  pub(super) fn reclaim_physical_watch(&mut self, id: &PhysicalDirId) {
    let Some(pw) = self.state.physical_watches.remove(id) else {
      return;
    };
    self.backend.unwatch(&pw.watched_path);
    self.state.watched_path_to_id.remove(&pw.watched_path);
    for dir in pw.logical_dirs {
      self.state.logical_to_physical.remove(&dir);
      self.state.logical_refs.remove(&dir);
    }
  }

  pub(super) fn unwatch_zero_refs(&mut self) {
    let zero_logical: Vec<InternedPath> = self
      .state
      .logical_to_physical
      .keys()
      .filter(|dir| self.state.logical_refs.get(*dir).copied().unwrap_or(0) == 0)
      .cloned()
      .collect();
    for dir in zero_logical {
      if let Some(id) = self.state.logical_to_physical.remove(&dir)
        && let Some(pw) = self.state.physical_watches.get_mut(&id)
      {
        pw.logical_dirs.remove(&dir);
      }
      self.state.logical_refs.remove(&dir);
    }

    let zero_physical: Vec<(PhysicalDirId, InternedPath)> = self
      .state
      .physical_watches
      .iter()
      .filter(|(_, pw)| pw.total_refs == 0)
      .map(|(id, pw)| (id.clone(), pw.watched_path.clone()))
      .collect();
    for (id, watched_path) in zero_physical {
      self.backend.unwatch(&watched_path);
      self.state.watched_path_to_id.remove(&watched_path);
      self.state.physical_watches.remove(&id);
    }
  }
}
