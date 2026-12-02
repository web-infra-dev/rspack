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
use rspack_paths::{InternedPath, InternedPathDashMap, InternedPathDashSet};
use rspack_util::fx_hash::FxHashMap;
use tokio::sync::Semaphore;

use crate::{
  directory_watcher::{DirectoryWatcher, WatcherSubKind},
  ignored::IgnoredMatcher,
  time::{FileRecord, FileTime, ReportedBaseline, metadata_mtime},
};

const MAX_CONCURRENT_SCANS: usize = 16;

#[derive(Clone, Default)]
pub struct DirectorySubscriptions {
  pub explicit: bool,
  pub parent: Option<InternedPath>,
}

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

pub(crate) enum MemberRemoval {
  /// Remove member completely (deleted from disk or unregistered below unwatched context).
  Clear { record_removed_time: bool },
  /// Keep `files` record because the path itself remains registered.
  KeepRegisteredFile,
  /// Detach parent context link from a still-explicitly-watched directory.
  DetachParentContext,
}

#[derive(Default)]
pub(crate) struct RemovedMembers {
  pub file: bool,
  pub directory: bool,
}

/// Owns the graph of per-directory `DirectoryWatcher` instances keyed by
/// normalized directory path.
///
/// Lock-order invariant: never hold two `DashMap` shard guards on `directories`
/// simultaneously, and never hold a shard guard across an `.await` point.
pub struct WatcherManager {
  pub directories: Arc<InternedPathDashMap<DirectoryWatcher>>,
  ancestor_dw_counts: RwLock<FxHashMap<InternedPath, usize>>,
  #[allow(dead_code)]
  pub(crate) absent_dws: InternedPathDashSet,
  #[allow(dead_code)]
  pub(crate) ignored: Arc<IgnoredMatcher>,
  #[allow(dead_code)]
  pub(crate) follow_symlinks: bool,
  #[allow(dead_code)]
  pub(crate) scan_semaphore: Arc<Semaphore>,
  #[allow(dead_code)]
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
      scan_semaphore: Arc::new(Semaphore::new(MAX_CONCURRENT_SCANS)),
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

/// Autonomous lifecycle APIs staged for PR C-3 (`scan/`) and PR C-4 (`events.rs` + `FsWatcher`).
#[allow(dead_code)]
impl WatcherManager {
  #[cfg(feature = "testing")]
  pub(crate) fn with_follow_symlinks(mut self, follow_symlinks: bool) -> Self {
    self.follow_symlinks = follow_symlinks;
    self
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

  pub(crate) fn has_descendant_dw(&self, norm: &InternedPath) -> bool {
    self
      .ancestor_dw_counts
      .read()
      .expect("ancestor_dw_counts poisoned")
      .contains_key(norm)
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
    let mut detach_parent = false;
    self.mutate_and_prune(&dir, &mut |dw| {
      let in_context = dw.context_files.contains(path) || dw.parent_watch_targets.contains(path);
      if !dw.has_file_or_missing_sub(path) {
        if !in_context {
          dw.files.remove(path);
        } else {
          dw.clear_file(path, FileRecord::clear_absent);
        }
      } else if removed_kind == WatcherSubKind::File && !dw.has_file_sub(path) && !in_context {
        dw.clear_file(path, |record| record.time = None);
      }
      reset_if_unowned(dw, &mut detach_parent)
    });
    if detach_parent {
      self.absent_dws.remove(&dir);
      self.detach_parent_watch(&dir);
    }
  }

  pub(crate) fn register_directory(&self, dir: &InternedPath, start_time: u64) -> InternedPath {
    let norm = normalize_dir_path(dir);
    let os_path = os_dir_path(&norm);
    let lstat = std::fs::symlink_metadata(&os_path).ok();
    let is_symlink = lstat
      .as_ref()
      .is_some_and(|meta| meta.file_type().is_symlink());
    let is_dir = if is_symlink {
      os_path.is_dir()
    } else {
      lstat.as_ref().is_some_and(|meta| meta.is_dir())
    };

    {
      let mut dw = self.watcher_mut(&norm);
      dw.add_subscription(&norm, WatcherSubKind::Directory, dir, start_time);
      dw.set_nested_watching(true);
      dw.exists_on_disk = is_dir;
    }

    if is_dir {
      self.absent_dws.remove(&norm);
      if is_symlink {
        self.attach_symlink_parent_watch(&norm, lstat.as_ref().and_then(metadata_mtime), false);
      }
    } else {
      self.absent_dws.insert(norm.clone());
    }

    norm
  }

  pub(crate) fn attach_symlink_parent_watch(
    &self,
    norm: &InternedPath,
    mtime: Option<SystemTime>,
    require_explicit: bool,
  ) -> bool {
    let Some(parent) = DirectoryWatcher::owner(norm) else {
      return true;
    };
    {
      let mut parent_dw = self.watcher_mut(&parent);
      parent_dw.parent_watch_targets.insert(norm.clone());
      if let Some(mtime) = mtime {
        parent_dw.set_file_time(norm, mtime, true, true);
      }
    }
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

  /// Unwatch an explicit directory. When `defer_prune` is true (during a
  /// `watch()` batch that also adds directories), a zero-owner DW with a
  /// non-zero `last_watch_event` is kept alive until `prune_deferred` runs
  /// after newly added parent contexts finish scanning so expanding from a
  /// child context to a parent context preserves observed removal `safe_time`.
  pub(crate) fn unregister_directory(
    &self,
    dir: &InternedPath,
    defer_prune: bool,
  ) -> Option<InternedPath> {
    let norm = normalize_dir_path(dir);
    let mut removed_subdirs = Vec::new();
    let mut detach_parent = false;
    let mut deferred = None;
    let mut still_parent_owned = false;

    self.mutate_and_prune(&norm, &mut |dw| {
      dw.remove_subscription(&norm, WatcherSubKind::Directory, dir);
      if !dw.has_explicit_directory_sub() {
        self.absent_dws.remove(&norm);
      }
      if !dw.is_active_directory() {
        dw.set_nested_watching(false);
        dw.cancel_scan();
        removed_subdirs = dw.clear_context_only_records();
        detach_parent = std::mem::take(&mut dw.watching_parent);
        if !dw.has_any_owner() {
          if defer_prune && dw.last_watch_event > 0 {
            deferred = Some(norm.clone());
            false
          } else {
            dw.last_watch_event = 0;
            true
          }
        } else {
          false
        }
      } else {
        still_parent_owned = !dw.has_explicit_directory_sub() && dw.parent_context.is_some();
        false
      }
    });

    if still_parent_owned && !os_dir_path(&norm).is_dir() {
      self.handle_directory_removed(&norm);
    }

    if detach_parent {
      self.detach_parent_watch(&norm);
    }
    if !removed_subdirs.is_empty() {
      self.unsubscribe_parents(removed_subdirs);
    }
    deferred
  }

  pub(crate) fn prune_deferred(&self, candidates: Vec<InternedPath>) {
    for norm in candidates {
      let mut detach_parent = false;
      self.mutate_and_prune(&norm, &mut |dw| reset_if_unowned(dw, &mut detach_parent));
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
      if !dw.has_file_or_missing_sub(child) && !dw.context_files.contains(child) {
        dw.files.remove(child);
      }
      reset_if_unowned(dw, &mut parent_detach)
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
          dw.set_nested_watching(false);
          dw.cancel_scan();
          let subdirs = dw.clear_context_only_records();
          stack.extend(subdirs);
          if !dw.has_any_owner() {
            dw.last_watch_event = 0;
            detach_parent = std::mem::take(&mut dw.watching_parent);
            true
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
    let root_norm = normalize_dir_path(root);
    if let Some(parent) = DirectoryWatcher::owner(&root_norm) {
      self.update_watcher(&parent, |dw| {
        if dw.directories.remove(&root_norm) {
          dw.directory_safe_times.remove(&root_norm);
        }
      });
    }

    let mut stack = vec![root_norm];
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
          if !dw.has_any_owner() {
            detach_parent = std::mem::take(&mut dw.watching_parent);
            true
          } else {
            false
          }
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

  pub(crate) fn total_file_records(&self) -> usize {
    self.directories.iter().map(|entry| entry.files.len()).sum()
  }

  #[cfg(feature = "testing")]
  pub(crate) fn total_context_members(&self) -> usize {
    self
      .directories
      .iter()
      .map(|entry| entry.context_files.len() + entry.directories.len())
      .sum()
  }
}

/// Legacy `PathManager` adapters (removed when PR C-4 switches `FsWatcher`).
impl WatcherManager {
  pub(crate) fn apply_subscription(
    &self,
    path: &InternedPath,
    kind: WatcherSubKind,
    start_time: Option<u64>,
  ) {
    match (kind, start_time) {
      (WatcherSubKind::Directory, Some(start_time)) => {
        self.watch_directory(path, start_time);
      }
      (WatcherSubKind::Directory, None) => self.unwatch_directory(path),
      (_, Some(start_time)) => {
        self.watch_file(path, kind, start_time);
      }
      (_, None) => self.unwatch_file(path, kind),
    }
  }

  pub fn watch_file(
    &self,
    path: &InternedPath,
    kind: WatcherSubKind,
    start_time: u64,
  ) -> Option<InternedPath> {
    let dir = DirectoryWatcher::owner(path)?;
    self
      .watcher_mut(&dir)
      .add_subscription(path, kind, path, start_time);
    Some(dir)
  }

  pub fn unwatch_file(&self, path: &InternedPath, kind: WatcherSubKind) {
    if let Some(dir) = DirectoryWatcher::owner(path) {
      self.update_watcher(&dir, |watcher| {
        watcher.remove_subscription(path, kind, path)
      });
    }
  }

  pub fn watch_directory(&self, dir: &InternedPath, start_time: u64) -> InternedPath {
    let norm = normalize_dir_path(dir);
    let mut watcher = self.watcher_mut(&norm);
    watcher.add_subscription(&norm, WatcherSubKind::Directory, dir, start_time);
    watcher.set_nested_watching(true);
    watcher.exists_on_disk = os_dir_path(&norm).is_dir();
    norm
  }

  pub fn unwatch_directory(&self, dir: &InternedPath) {
    self.update_watcher(dir, |watcher| {
      let watcher_path = watcher.path.clone();
      watcher.remove_subscription(&watcher_path, WatcherSubKind::Directory, dir);
      if !watcher.is_active_directory() {
        watcher.set_nested_watching(false);
      }
    });
  }

  pub(crate) fn clear_event_time(&self, path: &InternedPath) {
    self.update_watcher(path, |watcher| watcher.last_watch_event = 0);
  }

  pub(crate) fn event_time(&self, path: &InternedPath) -> Option<u64> {
    self
      .get(path)
      .map(|watcher| watcher.last_watch_event)
      .filter(|&time| time > 0)
  }

  pub(crate) fn set_last_watch_event(&self, path: &InternedPath, now: u64) {
    if let Some(mut watcher) = self.directories.get_mut(&normalize_dir_path(path))
      && watcher.is_active_directory()
    {
      watcher.last_watch_event = now;
    }
  }

  pub(crate) fn is_explicit_context(&self, path: &InternedPath) -> bool {
    self
      .get(path)
      .is_some_and(|watcher| watcher.has_explicit_directory_sub())
  }

  pub(crate) fn record_directory(
    &self,
    dir: &InternedPath,
    birthtime: SystemTime,
    mtime: Option<SystemTime>,
    initial: bool,
  ) -> bool {
    let norm = normalize_dir_path(dir);
    DirectoryWatcher::owner(&norm).is_some_and(|parent| {
      let added = self
        .watcher_mut(&parent)
        .set_directory(&norm, birthtime, mtime, initial);
      let mut child = self.watcher_mut(&norm);
      child.parent_context = Some(parent);
      child.exists_on_disk = true;
      child.set_nested_watching(true);
      added
    })
  }

  pub(crate) fn record_context_file(
    &self,
    path: &InternedPath,
    mtime: Option<SystemTime>,
    initial: bool,
    ignore_when_equal: bool,
  ) -> bool {
    let norm = normalize_dir_path(path);
    DirectoryWatcher::owner(&norm).is_some_and(|parent| {
      let mut watcher = self.watcher_mut(&parent);
      let updated =
        mtime.is_none_or(|time| watcher.set_file_time(&norm, time, initial, ignore_when_equal));
      watcher.context_files.insert(norm);
      updated
    })
  }

  pub(crate) fn clear_context_subdirectory(&self, path: &InternedPath) {
    let norm = normalize_dir_path(path);
    let mut was_directory = false;
    if let Some(parent) = DirectoryWatcher::owner(&norm) {
      self.update_watcher(&parent, |watcher| {
        was_directory = watcher.directories.remove(&norm);
        if was_directory {
          watcher.directory_safe_times.remove(&norm);
        }
      });
    }
    if was_directory {
      self.unsubscribe_parent(&norm);
    }
  }

  pub(crate) fn has_member(&self, path: &InternedPath) -> bool {
    let norm = normalize_dir_path(path);
    DirectoryWatcher::owner(&norm)
      .and_then(|dir| self.directories.get(&dir))
      .is_some_and(|watcher| {
        watcher.directories.contains(&norm) || watcher.context_files.contains(&norm)
      })
  }

  pub(crate) fn remove_member(
    &self,
    path: &InternedPath,
    initial: bool,
    removal: MemberRemoval,
  ) -> RemovedMembers {
    let norm = normalize_dir_path(path);
    let mut removed = RemovedMembers::default();
    if let Some(parent) = DirectoryWatcher::owner(&norm) {
      self.update_watcher(&parent, |watcher| match removal {
        MemberRemoval::Clear {
          record_removed_time,
        } => {
          removed.directory = watcher.directories.contains(&norm);
          removed.file = watcher.context_files.contains(&norm);
          watcher.set_missing(&norm, initial || !record_removed_time);
        }
        MemberRemoval::KeepRegisteredFile => {
          removed.directory = watcher.directories.remove(&norm);
          if removed.directory {
            watcher.directory_safe_times.remove(&norm);
          }
          removed.file = watcher.context_files.remove(&norm);
        }
        MemberRemoval::DetachParentContext => {
          removed.directory = watcher.directories.remove(&norm);
          if removed.directory {
            watcher.directory_safe_times.remove(&norm);
          }
        }
      });
    }
    if removed.directory || matches!(removal, MemberRemoval::DetachParentContext) {
      self.unsubscribe_parent(&norm);
    }
    removed
  }

  pub(crate) fn unsubscribe_parent(&self, path: &InternedPath) {
    self.update_watcher(path, |watcher| {
      watcher.parent_context = None;
      if !watcher.has_explicit_directory_sub() {
        watcher.set_nested_watching(false);
        watcher.last_watch_event = 0;
      }
    });
  }

  pub(crate) fn on_directory_removed(&self, dir: &InternedPath) {
    let mut removed_subdirs = Vec::new();
    self.update_watcher(dir, |watcher| {
      removed_subdirs = watcher.on_directory_removed();
    });
    for subdir in removed_subdirs {
      self.unsubscribe_parent(&subdir);
    }
  }
}

#[allow(dead_code)]
fn reset_if_unowned(dw: &mut DirectoryWatcher, detach_parent: &mut bool) -> bool {
  if !dw.has_any_owner() {
    dw.files.clear();
    dw.context_files.clear();
    dw.directories.clear();
    dw.directory_safe_times.clear();
    dw.removed_times.clear();
    dw.last_watch_event = 0;
    dw.cancel_scan();
    *detach_parent = std::mem::take(&mut dw.watching_parent);
    true
  } else {
    false
  }
}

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
