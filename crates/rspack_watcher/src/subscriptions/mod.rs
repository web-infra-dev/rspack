mod tracker;
mod update;

use std::{
  collections::hash_map::Entry,
  sync::{Arc, Mutex, MutexGuard},
  time::SystemTime,
};

use rspack_error::Result;
use rspack_paths::InternedPath;
use rspack_util::time::system_time_to_millis;
use tracker::SubscriptionTracker;
pub(crate) use tracker::SubscriptionView;
use update::UpdateBatch;

use crate::{
  FsEventKind,
  directory_watcher::WatcherSubKind,
  paths::{LogicalPath, LogicalPathMap, TargetPath, TargetRef},
  watcher_manager::WatcherManager,
};

/// Logical entry subscription kind (`files` vs `missing`), excluding internal
/// `DirectoryHop` targets which are owned by directory resolutions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogicalEntryKind {
  File,
  Missing,
}

impl LogicalEntryKind {
  fn as_watcher_kind(self) -> WatcherSubKind {
    match self {
      Self::File => WatcherSubKind::File,
      Self::Missing => WatcherSubKind::Missing,
    }
  }
}

#[derive(Clone, PartialEq, Eq)]
enum Resolution {
  Direct,
  Resolved(Arc<ResolvedTargets>),
}

#[derive(PartialEq, Eq)]
struct ResolvedTargets {
  // The resolver's first element can be ignored while its hops remain subscribed.
  target: Option<TargetPath>,
  hops: Vec<TargetPath>,
}

impl Resolution {
  fn target<'a>(&'a self, logical: &'a LogicalPath) -> Option<TargetRef<'a>> {
    match self {
      Self::Direct => Some(logical.as_direct_target()),
      Self::Resolved(paths) => paths.target.as_ref().map(TargetPath::as_ref),
    }
  }

  fn hops(&self) -> &[TargetPath] {
    match self {
      Self::Direct => &[],
      Self::Resolved(paths) => &paths.hops,
    }
  }

  fn contains_target(&self, logical: &LogicalPath, target: TargetRef<'_>) -> bool {
    self.target(logical) == Some(target) || self.hops().iter().any(|hop| hop.as_ref() == target)
  }

  fn for_each_target<'a>(&'a self, logical: &'a LogicalPath, mut f: impl FnMut(TargetRef<'a>)) {
    if let Some(target) = self.target(logical) {
      f(target);
    }
    for hop in self.hops() {
      f(hop.as_ref());
    }
  }
}

#[derive(Default)]
struct LogicalSubscriptions {
  files: LogicalPathMap<Resolution>,
  directories: LogicalPathMap<Resolution>,
  missing: LogicalPathMap<Resolution>,
}

impl LogicalSubscriptions {
  fn entry_map(&self, kind: LogicalEntryKind) -> &LogicalPathMap<Resolution> {
    match kind {
      LogicalEntryKind::File => &self.files,
      LogicalEntryKind::Missing => &self.missing,
    }
  }

  fn entry_map_mut(&mut self, kind: LogicalEntryKind) -> &mut LogicalPathMap<Resolution> {
    match kind {
      LogicalEntryKind::File => &mut self.files,
      LogicalEntryKind::Missing => &mut self.missing,
    }
  }

  fn len(&self) -> usize {
    self.files.len() + self.directories.len() + self.missing.len()
  }

  fn contains_entry(&self, kind: LogicalEntryKind, path: &LogicalPath) -> bool {
    self.entry_map(kind).contains_key(path)
  }

  fn insert_entry(
    &mut self,
    kind: LogicalEntryKind,
    path: LogicalPath,
    resolution: Resolution,
  ) -> bool {
    match self.entry_map_mut(kind).entry(path) {
      Entry::Vacant(slot) => {
        slot.insert(resolution);
        true
      }
      Entry::Occupied(_) => false,
    }
  }

  fn remove_entry(&mut self, kind: LogicalEntryKind, path: &LogicalPath) -> Option<Resolution> {
    self.entry_map_mut(kind).remove(path)
  }

  fn contains_directory(&self, path: &LogicalPath) -> bool {
    self.directories.contains_key(path)
  }

  fn insert_directory(&mut self, path: LogicalPath, resolution: Resolution) -> bool {
    match self.directories.entry(path) {
      Entry::Vacant(slot) => {
        slot.insert(resolution);
        true
      }
      Entry::Occupied(_) => false,
    }
  }

  fn remove_directory(&mut self, path: &LogicalPath) -> Option<Resolution> {
    self.directories.remove(path)
  }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum AttachSource {
  Entry(LogicalEntryKind, TargetPath),
  Directory(TargetPath),
  DirectoryHop(TargetPath),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AttachEvent {
  source: AttachSource,
  pub(crate) dep: LogicalPath,
  pub(crate) raw: InternedPath,
  pub(crate) kind: FsEventKind,
}

impl AttachEvent {
  fn still_attached(&self, logical: &LogicalSubscriptions) -> bool {
    match &self.source {
      AttachSource::Entry(kind, path) => logical
        .entry_map(*kind)
        .get(&self.dep)
        .is_some_and(|res| res.contains_target(&self.dep, path.as_ref())),
      AttachSource::Directory(dir) => logical
        .directories
        .get(&self.dep)
        .is_some_and(|res| res.target(&self.dep) == Some(dir.as_ref())),
      AttachSource::DirectoryHop(hop) => logical
        .directories
        .get(&self.dep)
        .is_some_and(|res| res.hops().contains(hop)),
    }
  }
}

#[derive(Default)]
pub(crate) struct SubscriptionDelta {
  #[cfg(feature = "testing")]
  pub(crate) added_files: Vec<LogicalPath>,
  #[cfg(feature = "testing")]
  pub(crate) added_directories: Vec<LogicalPath>,
  #[cfg(feature = "testing")]
  pub(crate) added_missing: Vec<LogicalPath>,
  pub(crate) dirs_to_scan: Vec<InternedPath>,
  pub(crate) attach_events: Vec<AttachEvent>,
  pub(crate) deferred_prune: Vec<InternedPath>,
}

/// Logical subscription state (files, directories, missing) and persisted
/// resolution chains backed by `WatcherManager`.
pub(crate) struct SubscriptionState {
  files: SubscriptionTracker,
  directories: SubscriptionTracker,
  missing: SubscriptionTracker,
  logical: Mutex<LogicalSubscriptions>,
  pub(crate) manager: Arc<WatcherManager>,
}

impl Default for SubscriptionState {
  fn default() -> Self {
    Self::new(Arc::new(WatcherManager::default()))
  }
}

impl SubscriptionState {
  pub(crate) fn new(manager: Arc<WatcherManager>) -> Self {
    Self {
      files: SubscriptionTracker::default(),
      directories: SubscriptionTracker::default(),
      missing: SubscriptionTracker::default(),
      logical: Mutex::new(LogicalSubscriptions::default()),
      manager,
    }
  }

  fn entry_tracker(&self, kind: LogicalEntryKind) -> &SubscriptionTracker {
    match kind {
      LogicalEntryKind::File => &self.files,
      LogicalEntryKind::Missing => &self.missing,
    }
  }

  fn watcher_tracker(&self, kind: WatcherSubKind) -> &SubscriptionTracker {
    match kind {
      WatcherSubKind::File | WatcherSubKind::DirectoryHop => &self.files,
      WatcherSubKind::Missing => &self.missing,
    }
  }

  fn lock_logical(&self) -> MutexGuard<'_, LogicalSubscriptions> {
    self.logical.lock().expect("logical lock poisoned")
  }

  pub(crate) fn reset(&self) {
    self.files.reset_deltas();
    self.directories.reset_deltas();
    self.missing.reset_deltas();
  }

  pub(crate) fn view(&self) -> SubscriptionView<'_> {
    SubscriptionView {
      files: &self.files,
      directories: &self.directories,
      missing: &self.missing,
      follow_symlinks: self.manager.follow_symlinks,
    }
  }

  pub(crate) fn index_sizes(&self) -> (usize, usize) {
    let logical_count = self.lock_logical().len();
    (
      self
        .manager
        .directories
        .iter()
        .map(|entry| entry.files.len())
        .sum(),
      logical_count,
    )
  }

  #[cfg(feature = "testing")]
  pub(crate) fn context_index_len(&self) -> usize {
    self
      .manager
      .directories
      .iter()
      .map(|entry| entry.context_files.len() + entry.directories.len())
      .sum()
  }

  #[cfg(any(test, feature = "testing"))]
  pub(crate) async fn update_with_start_time(
    &self,
    files: (Vec<InternedPath>, Vec<InternedPath>),
    directories: (Vec<InternedPath>, Vec<InternedPath>),
    missing: (Vec<InternedPath>, Vec<InternedPath>),
    start_time: SystemTime,
  ) -> Result<SubscriptionDelta> {
    self
      .update(files, directories, missing, start_time, None)
      .await
  }

  /// Apply incremental subscription diff to `WatcherManager`.
  ///
  /// - Removals run with zero JS `ignored` calls and zero filesystem syscalls.
  /// - Additions register each accepted path into its `DirectoryWatcher`
  ///   immediately after its `ignored` check completes, so mid-batch snapshots
  ///   and live events see already-registered files immediately.
  #[inline(never)]
  pub(crate) async fn update(
    &self,
    files: (Vec<InternedPath>, Vec<InternedPath>),
    directories: (Vec<InternedPath>, Vec<InternedPath>),
    missing: (Vec<InternedPath>, Vec<InternedPath>),
    start_time: SystemTime,
    pending: Option<SubscriptionDelta>,
  ) -> Result<SubscriptionDelta> {
    let batch = UpdateBatch::new(self, system_time_to_millis(start_time));
    Ok(batch.apply(files, directories, missing, pending).await)
  }
}
