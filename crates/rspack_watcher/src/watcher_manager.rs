use std::{
  borrow::Cow,
  path::Path,
  sync::{
    Arc, RwLock,
    atomic::{AtomicBool, Ordering},
  },
  time::SystemTime,
};

use dashmap::mapref::one::{Ref, RefMut};
use rspack_paths::{InternedPath, InternedPathDashMap, InternedPathDashSet, InternedPathSet};
use rspack_util::fx_hash::FxHashMap;

use crate::{
  FsEventKind,
  directory_watcher::{DirectoryWatcher, WatcherSubKind},
  ignored::IgnoredMatcher,
  time::{FileTime, ReportedBaseline, disk_mtime, probe_directory},
};

#[cfg(feature = "testing")]
#[derive(Clone, Default)]
pub struct DirectorySubscriptions {
  pub explicit: bool,
  pub parent: Option<InternedPath>,
}

#[cfg(feature = "testing")]
pub trait ContextLookup {
  fn subscriptions(&self, path: &InternedPath) -> DirectorySubscriptions;
  fn logical_directories(&self, path: &InternedPath) -> Vec<InternedPath> {
    vec![path.clone()]
  }
}

pub fn normalize_dir_path(path: &InternedPath) -> InternedPath {
  #[cfg(unix)]
  use std::os::unix::ffi::OsStrExt;
  let bytes = path.as_os_str().as_encoded_bytes();
  #[cfg(not(unix))]
  return if matches!(bytes.last(), Some(b'/' | b'\\')) {
    InternedPath::from(path.as_path().components().collect::<std::path::PathBuf>())
  } else {
    path.clone()
  };
  #[cfg(unix)]
  {
    if bytes.last() != Some(&b'/') {
      return path.clone();
    }
    let len = bytes
      .iter()
      .rposition(|&byte| byte != b'/')
      .map_or(1, |index| index + 1);
    InternedPath::from(Path::new(std::ffi::OsStr::from_bytes(&bytes[..len])))
  }
}

pub(crate) fn os_dir_path(path: &Path) -> Cow<'_, Path> {
  #[cfg(windows)]
  return Cow::Owned(path.components().collect());
  #[cfg(not(windows))]
  Cow::Borrowed(path)
}

pub(crate) struct FileAttachOutcome {
  pub dir: InternedPath,
  pub needs_initial_scan: bool,
  pub event: Option<(InternedPath, FsEventKind)>,
}

pub(crate) struct DirAttachOutcome {
  pub norm: InternedPath,
  pub needs_initial_scan: bool,
  pub events: Vec<(InternedPath, FsEventKind)>,
  pub nested_subdirs: Vec<InternedPath>,
}

/// Owns the graph of per-directory `DirectoryWatcher` instances keyed by
/// normalized directory path.
///
/// Lock-order invariant: never hold two `DashMap` shard guards on `directories`
/// simultaneously, and never hold a shard guard across an `.await` point.
pub struct WatcherManager {
  pub directories: Arc<InternedPathDashMap<DirectoryWatcher>>,
  ancestor_dw_counts: RwLock<FxHashMap<InternedPath, usize>>,
  pub(crate) absent_dws: InternedPathDashSet,
  pub(crate) ignored: Arc<IgnoredMatcher>,
  pub(crate) follow_symlinks: bool,
  pub(crate) closed: Arc<AtomicBool>,
}

impl Default for WatcherManager {
  fn default() -> Self {
    Self::new(Arc::new(IgnoredMatcher::None), false)
  }
}

impl WatcherManager {
  pub(crate) fn new(ignored: Arc<IgnoredMatcher>, follow_symlinks: bool) -> Self {
    Self {
      directories: Arc::new(InternedPathDashMap::default()),
      ancestor_dw_counts: RwLock::new(FxHashMap::default()),
      absent_dws: InternedPathDashSet::default(),
      ignored,
      follow_symlinks,
      closed: Arc::new(AtomicBool::new(false)),
    }
  }

  fn record_ancestor_dw_insert(&self, norm: &InternedPath) {
    let mut counts = self
      .ancestor_dw_counts
      .write()
      .expect("ancestor_dw_counts poisoned");
    for ancestor in norm.ancestors().skip(1) {
      let key = normalize_dir_path(&InternedPath::from(ancestor));
      *counts.entry(key).or_insert(0) += 1;
    }
  }

  fn record_ancestor_dw_remove(&self, norm: &InternedPath) {
    let mut counts = self
      .ancestor_dw_counts
      .write()
      .expect("ancestor_dw_counts poisoned");
    for ancestor in norm.ancestors().skip(1) {
      let key = normalize_dir_path(&InternedPath::from(ancestor));
      if let Some(count) = counts.get_mut(&key) {
        *count = count.saturating_sub(1);
        if *count == 0 {
          counts.remove(&key);
        }
      }
    }
  }

  pub(crate) fn watcher_mut(
    &self,
    norm: &InternedPath,
  ) -> RefMut<'_, InternedPath, DirectoryWatcher> {
    let mut inserted = false;
    let guard = self.directories.entry(norm.clone()).or_insert_with(|| {
      inserted = true;
      DirectoryWatcher::new(norm.clone())
    });
    if inserted {
      self.record_ancestor_dw_insert(norm);
    }
    guard
  }

  pub fn get(&self, path: &InternedPath) -> Option<Ref<'_, InternedPath, DirectoryWatcher>> {
    self.directories.get(&normalize_dir_path(path))
  }

  #[inline(never)]
  fn mutate_and_prune(
    &self,
    key: &InternedPath,
    update: &mut dyn FnMut(&mut DirectoryWatcher) -> bool,
  ) {
    if self
      .directories
      .remove_if_mut(key, |_, dw| update(dw))
      .is_some()
    {
      self.record_ancestor_dw_remove(key);
    }
  }

  pub(crate) fn update_watcher(
    &self,
    path: &InternedPath,
    mut update: impl FnMut(&mut DirectoryWatcher),
  ) {
    let norm = normalize_dir_path(path);
    self.mutate_and_prune(&norm, &mut |watcher| {
      update(watcher);
      watcher.is_unused()
    });
  }
}

impl WatcherManager {
  #[cfg(feature = "testing")]
  pub(crate) fn with_follow_symlinks(mut self, follow_symlinks: bool) -> Self {
    self.follow_symlinks = follow_symlinks;
    self
  }

  #[cfg(feature = "testing")]
  pub fn unwatch_file(&self, path: &InternedPath, kind: WatcherSubKind) {
    if let Some(dir) = DirectoryWatcher::owner(path) {
      self.update_watcher(&dir, |watcher| {
        watcher.remove_subscription(path, kind, path)
      });
    }
  }

  #[cfg(feature = "testing")]
  pub fn watch_directory(&self, dir: &InternedPath, start_time: u64) -> InternedPath {
    let norm = normalize_dir_path(dir);
    let mut watcher = self.watcher_mut(&norm);
    watcher.add_subscription(&norm, WatcherSubKind::Directory, dir, start_time);
    watcher.set_nested_watching(true);
    watcher.exists_on_disk = os_dir_path(&norm).is_dir();
    norm
  }

  #[cfg(feature = "testing")]
  pub fn unwatch_directory(&self, dir: &InternedPath) {
    self.update_watcher(dir, |watcher| {
      let watcher_path = watcher.path.clone();
      watcher.remove_subscription(&watcher_path, WatcherSubKind::Directory, dir);
      if !watcher.is_active_directory() {
        watcher.set_nested_watching(false);
      }
    });
  }

  pub(crate) fn is_closed(&self) -> bool {
    self.closed.load(Ordering::Acquire)
  }

  pub(crate) fn close(&self) {
    self.closed.store(true, Ordering::Release);
    let keys: Vec<_> = self
      .directories
      .iter()
      .map(|entry| entry.key().clone())
      .collect();
    for key in keys {
      if let Some(mut dw) = self.directories.get_mut(&key) {
        dw.cancel_scan();
      }
    }
  }

  pub(crate) async fn is_ignored_path(&self, path: &Path) -> bool {
    self.ignored.is_ignored(&path.to_string_lossy()).await
  }

  pub(crate) fn has_no_ignored(&self) -> bool {
    self.ignored.is_none()
  }

  pub(crate) fn has_async_ignored(&self) -> bool {
    self.ignored.is_async()
  }

  pub(crate) fn has_descendant_dw(&self, norm: &InternedPath) -> bool {
    self
      .ancestor_dw_counts
      .read()
      .expect("ancestor_dw_counts poisoned")
      .contains_key(norm)
  }

  pub(crate) fn parent_has_missing_sub(&self, norm: &InternedPath) -> bool {
    DirectoryWatcher::owner(norm)
      .and_then(|parent| self.directories.get(&parent))
      .is_some_and(|dw| dw.has_missing_sub(norm))
  }

  // Walk `parent_context` without path-length heuristics (Windows `InternedPath`
  // can keep `.\` spellings); track visited nodes on deep chains to break cycles.
  pub(crate) fn min_ancestor_dir_start_time(&self, norm: &InternedPath) -> Option<u64> {
    let (mut min_start, mut current, mut steps) = (None::<u64>, Some(norm.clone()), 0usize);
    let mut visited: Option<InternedPathSet> = None;
    while let Some(dir) = current {
      let Some(dw) = self.directories.get(&dir) else {
        break;
      };
      if steps >= 64 && !visited.get_or_insert_default().insert(dir) {
        break;
      }
      if let Some(st) = dw.min_directory_start_time() {
        min_start = Some(min_start.map_or(st, |prev| prev.min(st)));
      }
      current = dw.parent_context.clone();
      steps += 1;
    }
    min_start
  }

  pub(crate) fn remove_file_subscription(&self, path: &InternedPath, kind: WatcherSubKind) {
    if let Some(dir) = DirectoryWatcher::owner(path)
      && let Some(mut dw) = self.directories.get_mut(&dir)
    {
      dw.remove_subscription(path, kind, path);
    }
  }

  pub(crate) fn prune_file_record(&self, path: &InternedPath, removed_kind: WatcherSubKind) {
    let Some(dir) = DirectoryWatcher::owner(path) else {
      return;
    };
    let below_context = removed_kind == WatcherSubKind::File
      && path.ancestors().skip(1).any(|ancestor| {
        self
          .directories
          .get(&normalize_dir_path(&InternedPath::from(ancestor)))
          .is_some_and(|dw| dw.has_explicit_directory_sub())
      });
    let mut detach_parent = false;
    self.mutate_and_prune(&dir, &mut |dw| {
      if removed_kind == WatcherSubKind::File
        && !dw.has_file_sub(path)
        && dw.has_missing_sub(path)
        && !below_context
        && !dw.is_active_directory()
      {
        dw.clear_file(path, |record| record.time = None);
      }
      dw.reset_if_unowned(&mut detach_parent)
    });
    if detach_parent {
      self.absent_dws.remove(&dir);
      self.detach_parent_watch(&dir);
    }
  }

  pub(crate) fn attach_directory(&self, dir: &InternedPath, start_time: u64) -> DirAttachOutcome {
    let norm = normalize_dir_path(dir);
    let os_path = os_dir_path(&norm);
    let (is_dir, is_symlink, dir_mtime) = probe_directory(&os_path);
    let parent_has_missing = self.parent_has_missing_sub(&norm);

    let (needs_initial_scan, events, nested_subdirs) = {
      let mut dw = self.watcher_mut(&norm);
      dw.add_subscription(&norm, WatcherSubKind::Directory, dir, start_time);
      let turned_nested = dw.set_nested_watching(true);
      if dw.initial_scan || is_dir {
        dw.exists_on_disk = is_dir;
      }
      if dw.initial_scan {
        (true, Vec::new(), Vec::new())
      } else {
        let events = dw.collect_directory_attach_events(start_time, parent_has_missing, dir_mtime);
        let (rescan_self, nested_subdirs) =
          dw.nested_attach_plan(turned_nested, self.follow_symlinks);
        (rescan_self, events, nested_subdirs)
      }
    };

    if is_dir {
      self.absent_dws.remove(&norm);
      if is_symlink {
        self.attach_symlink_parent_watch(&norm, false);
      }
    } else {
      self.absent_dws.insert(norm.clone());
    }

    DirAttachOutcome {
      norm,
      needs_initial_scan,
      events,
      nested_subdirs,
    }
  }

  pub(crate) fn attach_existing_nested_subdirs(
    &self,
    parent: &InternedPath,
    subdirs: Vec<InternedPath>,
    start_time: u64,
  ) -> (Vec<InternedPath>, Vec<(InternedPath, FsEventKind)>) {
    let mut dirs_to_scan = Vec::new();
    let mut events = Vec::new();
    let mut worklist = vec![(parent.clone(), subdirs)];

    while let Some((p, children)) = worklist.pop() {
      for child_dir in children {
        let child_mtime = (start_time > 1
          && self
            .directories
            .get(&child_dir)
            .is_some_and(|dw| !dw.initial_scan && dw.exists_on_disk))
        .then(|| disk_mtime(&child_dir))
        .flatten();
        let (scan_child, child_events, next_children) = {
          let mut child = self.watcher_mut(&child_dir);
          let was_initial = child.initial_scan;
          let prev_exists = child.exists_on_disk;
          let turned_nested = child.set_nested_watching(true);
          child.parent_context = Some(p.clone());
          child.exists_on_disk = true;
          if was_initial || !prev_exists {
            (true, Vec::new(), Vec::new())
          } else {
            let child_events =
              child.collect_directory_attach_events(start_time, false, child_mtime);
            let (rescan_self, next_children) =
              child.nested_attach_plan(turned_nested, self.follow_symlinks);
            (rescan_self, child_events, next_children)
          }
        };
        self.absent_dws.remove(&child_dir);
        events.extend(child_events);
        if scan_child {
          dirs_to_scan.push(child_dir);
        } else if !next_children.is_empty() {
          worklist.push((child_dir, next_children));
        }
      }
    }

    (dirs_to_scan, events)
  }

  pub(crate) fn attach_symlink_parent_watch(
    &self,
    norm: &InternedPath,
    require_explicit: bool,
  ) -> bool {
    let Some(parent) = DirectoryWatcher::owner(norm) else {
      return true;
    };
    self
      .watcher_mut(&parent)
      .parent_watch_targets
      .insert(norm.clone());
    let attached = !self.is_closed()
      && self.directories.get_mut(norm).is_some_and(|mut dw| {
        if require_explicit && !dw.has_explicit_directory_sub() {
          return false;
        }
        dw.watching_parent = true;
        true
      });
    if !attached && require_explicit {
      self.detach_parent_watch(norm);
    }
    attached
  }

  pub(crate) fn remove_directory_subscription(&self, dir: &InternedPath) {
    let norm = normalize_dir_path(dir);
    if let Some(mut dw) = self.directories.get_mut(&norm) {
      dw.remove_subscription(&norm, WatcherSubKind::Directory, dir);
    }
  }

  async fn demote_to_ancestor(&self, norm: &InternedPath, has_parent_context: bool) -> bool {
    let mut chain = Vec::new();
    let mut current = norm.clone();
    loop {
      let Some(parent) = DirectoryWatcher::owner(&current) else {
        return false;
      };
      let parent_active = self
        .directories
        .get(&parent)
        .is_some_and(|dw| dw.is_active_directory());
      let skip_ignore_check = has_parent_context && parent_active && current == *norm;
      if !skip_ignore_check && self.is_ignored_path(current.as_ref()).await {
        return false;
      }
      let os_path = os_dir_path(&current);
      let Ok(meta) = std::fs::symlink_metadata(&os_path) else {
        return false;
      };
      let is_dir = if meta.file_type().is_symlink() {
        self.follow_symlinks && os_path.is_dir()
      } else {
        meta.is_dir()
      };
      if !is_dir {
        return false;
      }
      let birthtime = meta
        .created()
        .ok()
        .or_else(|| meta.modified().ok())
        .unwrap_or(SystemTime::UNIX_EPOCH);
      chain.push((parent.clone(), current, birthtime));
      if parent_active {
        break;
      }
      current = parent;
    }
    for (parent, child, birthtime) in chain.into_iter().rev() {
      self
        .watcher_mut(&parent)
        .set_directory(&child, birthtime, None, true);
      let mut dw = self.watcher_mut(&child);
      dw.parent_context = Some(parent);
      dw.exists_on_disk = true;
      dw.set_nested_watching(true);
    }
    true
  }

  /// Prune an unwatched explicit directory after additions in the same batch
  /// have registered. When `defer_prune` is true, a zero-owner DW with a
  /// non-zero `last_watch_event` is kept alive until `prune_deferred` runs
  /// after newly added parent contexts finish scanning.
  pub(crate) async fn prune_directory(
    &self,
    dir: &InternedPath,
    defer_prune: bool,
  ) -> Option<InternedPath> {
    let norm = normalize_dir_path(dir);
    let (detach_parent, has_parent_context) = {
      let mut dw = self.directories.get_mut(&norm)?;
      if dw.has_explicit_directory_sub() {
        return None;
      }
      self.absent_dws.remove(&norm);
      (
        std::mem::take(&mut dw.watching_parent),
        dw.parent_context.is_some(),
      )
    };
    if detach_parent {
      self.detach_parent_watch(&norm);
    }

    let has_active_ancestor = has_parent_context
      || norm.ancestors().skip(1).any(|ancestor| {
        self
          .get(&InternedPath::from(ancestor))
          .is_some_and(|dw| dw.is_active_directory())
      });
    if has_active_ancestor {
      if self.demote_to_ancestor(&norm, has_parent_context).await {
        return None;
      }
      if std::fs::symlink_metadata(os_dir_path(&norm)).is_err() {
        self.handle_directory_removed(&norm);
        return None;
      }
      if let Some(parent) = DirectoryWatcher::owner(&norm) {
        self.update_watcher(&parent, |dw| {
          if dw.directories.remove(&norm) {
            dw.directory_safe_times.remove(&norm);
          }
        });
      }
      self.unsubscribe_parents(vec![norm]);
      return None;
    }

    let mut removed_subdirs = Vec::new();
    let mut deferred = None;
    self.mutate_and_prune(&norm, &mut |dw| {
      if dw.is_active_directory() {
        return false;
      }
      if dw.set_nested_watching(false) {
        dw.context_files.clear();
      }
      dw.cancel_scan();
      removed_subdirs = dw.nested_child_dirs();
      if dw.has_any_owner() {
        return false;
      }
      if defer_prune && (dw.last_watch_event > 0 || dw.observed_dir_time.is_some()) {
        deferred = Some(norm.clone());
        return false;
      }
      let mut detach_unused = false;
      dw.reset_if_unowned(&mut detach_unused)
    });
    if !removed_subdirs.is_empty() {
      self.unsubscribe_parents(removed_subdirs);
    }
    deferred
  }

  pub(crate) fn prune_deferred(&self, candidates: Vec<InternedPath>) {
    for norm in candidates {
      let mut detach_parent = false;
      self.mutate_and_prune(&norm, &mut |dw| dw.reset_if_unowned(&mut detach_parent));
      if detach_parent {
        self.detach_parent_watch(&norm);
      }
    }
  }

  pub(crate) fn detach_parent_watch(&self, child: &InternedPath) {
    let Some(parent) = DirectoryWatcher::owner(child) else {
      return;
    };
    let mut parent_detach = false;
    self.mutate_and_prune(&parent, &mut |dw| {
      dw.parent_watch_targets.remove(child);
      if !dw.nested_watching && !dw.has_file_or_missing_sub(child) {
        dw.files.remove(child);
      }
      dw.reset_if_unowned(&mut parent_detach)
    });
    if parent_detach {
      self.detach_parent_watch(&parent);
    }
  }

  pub(crate) fn unsubscribe_parents(&self, initial_dirs: Vec<InternedPath>) {
    let mut stack = initial_dirs;
    while let Some(dir) = stack.pop() {
      let norm = normalize_dir_path(&dir);
      let mut detach_parent = false;
      self.mutate_and_prune(&norm, &mut |dw| {
        dw.parent_context = None;
        if !dw.has_explicit_directory_sub() {
          if dw.set_nested_watching(false) {
            dw.context_files.clear();
          }
          dw.cancel_scan();
          detach_parent = std::mem::take(&mut dw.watching_parent);
          let subdirs = dw.nested_child_dirs();
          stack.extend(subdirs);
          if !dw.has_any_owner() {
            let mut unused = false;
            dw.reset_if_unowned(&mut unused)
          } else {
            false
          }
        } else {
          false
        }
      });
      if detach_parent {
        self.detach_parent_watch(&norm);
      }
    }
  }

  pub(crate) fn handle_directory_removed(&self, root: &InternedPath) {
    self.clear_directory_tree(root, true);
  }

  pub(crate) fn handle_directory_not_dir(&self, root: &InternedPath) {
    self.clear_directory_tree(root, false);
  }

  pub(crate) fn clear_removed_subdirs(&self, subdirs: Vec<InternedPath>) {
    self.clear_directory_subtree_stack(subdirs);
  }

  fn clear_directory_tree(&self, root: &InternedPath, clear_parent_file: bool) {
    let root_norm = normalize_dir_path(root);
    if let Some(parent) = DirectoryWatcher::owner(&root_norm) {
      self.update_watcher(&parent, |dw| {
        if clear_parent_file {
          dw.set_missing(&root_norm, true);
        } else if dw.directories.remove(&root_norm) {
          dw.directory_safe_times.remove(&root_norm);
        }
      });
    }

    self.clear_directory_subtree_stack(vec![root_norm]);
  }

  fn clear_directory_subtree_stack(&self, mut stack: Vec<InternedPath>) {
    while let Some(dir) = stack.pop() {
      let mut detach_parent = false;
      self.mutate_and_prune(&dir, &mut |dw| {
        let subdirs = dw.on_directory_removed();
        stack.extend(subdirs);
        dw.parent_context = None;
        if dw.has_explicit_directory_sub() {
          self.absent_dws.insert(dir.clone());
          false
        } else {
          dw.set_nested_watching(false);
          self.absent_dws.remove(&dir);
          detach_parent = std::mem::take(&mut dw.watching_parent);
          !dw.has_any_owner()
        }
      });
      if detach_parent {
        self.detach_parent_watch(&dir);
      }
    }
  }

  pub(crate) fn record_discovered_directory(
    &self,
    dir: &InternedPath,
    birthtime: SystemTime,
    mtime: Option<SystemTime>,
    initial: bool,
  ) -> bool {
    if self.is_closed() {
      return false;
    }
    let norm = normalize_dir_path(dir);
    let Some(parent) = DirectoryWatcher::owner(&norm) else {
      return false;
    };
    let added = {
      let Some(mut parent_dw) = self.directories.get_mut(&parent) else {
        return false;
      };
      if !parent_dw.nested_watching {
        return false;
      }
      let added = parent_dw.set_directory(&norm, birthtime, mtime, initial);
      parent_dw.record_live_update(&norm);
      added
    };
    if self.is_closed() {
      return false;
    }
    {
      let mut child = self.watcher_mut(&norm);
      child.parent_context = Some(parent.clone());
      child.exists_on_disk = true;
      child.set_nested_watching(true);
    }
    let parent_still_valid = !self.is_closed()
      && self
        .directories
        .get(&parent)
        .is_some_and(|dw| dw.nested_watching && dw.directories.contains(&norm));
    if !parent_still_valid {
      self.unsubscribe_parents(vec![norm]);
      return false;
    }
    self.absent_dws.remove(&norm);
    added
  }

  pub(crate) fn set_file_time_if_absent(&self, path: &InternedPath, mtime: SystemTime) {
    let owner = DirectoryWatcher::owner_or_self(path);
    let mut dw = self.watcher_mut(&owner);
    let record = dw.files.entry(path.clone()).or_default();
    if !matches!(record.reported, ReportedBaseline::Present(_)) {
      record.reported = ReportedBaseline::Present(mtime);
    }
    record.time.get_or_insert_with(|| FileTime::initial(mtime));
  }

  pub(crate) fn active_nested_directories(&self) -> Vec<InternedPath> {
    self
      .directories
      .iter()
      .filter(|entry| {
        entry.nested_watching && entry.exists_on_disk && !entry.has_explicit_directory_sub()
      })
      .map(|entry| entry.key().clone())
      .collect()
  }
  pub(crate) fn attach_file(
    &self,
    path: &InternedPath,
    kind: WatcherSubKind,
    start_time: u64,
  ) -> Option<FileAttachOutcome> {
    let dir = DirectoryWatcher::owner(path)?;
    let mut dw = self.watcher_mut(&dir);
    dw.add_subscription(path, kind, path, start_time);
    if dw.is_scanning() {
      let initial = dw.initial_scan;
      dw.request_scan_again(initial);
    }
    let needs_initial_scan = dw.initial_scan && !dw.is_scanning();
    let event = dw
      .check_target_on_attach(path, kind, start_time)
      .map(|event_kind| (path.clone(), event_kind));
    Some(FileAttachOutcome {
      dir,
      needs_initial_scan,
      event,
    })
  }

  #[cfg(feature = "testing")]
  pub fn watch_file(
    &self,
    path: &InternedPath,
    kind: WatcherSubKind,
    start_time: u64,
  ) -> Option<InternedPath> {
    self.attach_file(path, kind, start_time).map(|o| o.dir)
  }
}

#[cfg(feature = "testing")]
impl ContextLookup for WatcherManager {
  fn subscriptions(&self, path: &InternedPath) -> DirectorySubscriptions {
    self
      .get(path)
      .map_or_else(Default::default, |watcher| DirectorySubscriptions {
        explicit: watcher.has_explicit_directory_sub(),
        parent: watcher.parent_context.clone(),
      })
  }

  fn logical_directories(&self, path: &InternedPath) -> Vec<InternedPath> {
    self
      .get(path)
      .map_or_else(Vec::new, |watcher| watcher.logical_directories())
  }
}
