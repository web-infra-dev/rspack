mod tracker;
mod update;

use std::{
  borrow::Cow,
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
  paths::{LogicalPath, LogicalPathMap, TargetPath},
  watcher_manager::WatcherManager,
};

/// Logical entry subscription kind (`files` vs `missing`), excluding internal
/// `DirectoryHop` targets which are owned by directory resolutions.
#[derive(Clone, Copy)]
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

enum ResolvedTargets<'a> {
  Direct(TargetPath),
  Slice(&'a [TargetPath]),
}

impl ResolvedTargets<'_> {
  fn as_slice(&self) -> &[TargetPath] {
    match self {
      Self::Direct(target) => std::slice::from_ref(target),
      Self::Slice(targets) => targets,
    }
  }
}

#[derive(Clone)]
enum FileResolution {
  Direct,
  Targets(Arc<[TargetPath]>),
}

impl FileResolution {
  fn targets(&self, logical: &LogicalPath) -> ResolvedTargets<'_> {
    match self {
      Self::Direct => ResolvedTargets::Direct(logical.to_direct_target()),
      Self::Targets(targets) => ResolvedTargets::Slice(targets),
    }
  }
}

#[derive(Clone)]
enum DirResolution {
  /// Unaliased directory where the logical path itself is the sole target and there are no hops.
  Direct,
  /// Symlink-resolved or target-filtered directory with an optional target and shared hops slice.
  Resolved {
    target: Option<TargetPath>,
    hops: Arc<[TargetPath]>,
  },
}

impl DirResolution {
  fn target(&self, logical: &LogicalPath) -> Option<Cow<'_, TargetPath>> {
    match self {
      Self::Direct => Some(Cow::Owned(logical.to_direct_target())),
      Self::Resolved { target, .. } => target.as_ref().map(Cow::Borrowed),
    }
  }

  fn hops(&self) -> &[TargetPath] {
    match self {
      Self::Direct => &[],
      Self::Resolved { hops, .. } => hops,
    }
  }
}

#[derive(Default)]
struct LogicalSubscriptions {
  files: LogicalPathMap<FileResolution>,
  directories: LogicalPathMap<DirResolution>,
  missing: LogicalPathMap<FileResolution>,
}

impl LogicalSubscriptions {
  fn entry_map(&self, kind: LogicalEntryKind) -> &LogicalPathMap<FileResolution> {
    match kind {
      LogicalEntryKind::File => &self.files,
      LogicalEntryKind::Missing => &self.missing,
    }
  }

  fn entry_map_mut(&mut self, kind: LogicalEntryKind) -> &mut LogicalPathMap<FileResolution> {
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
    resolution: FileResolution,
  ) -> bool {
    match self.entry_map_mut(kind).entry(path) {
      Entry::Vacant(slot) => {
        slot.insert(resolution);
        true
      }
      Entry::Occupied(_) => false,
    }
  }

  fn remove_entry(&mut self, kind: LogicalEntryKind, path: &LogicalPath) -> Option<FileResolution> {
    self.entry_map_mut(kind).remove(path)
  }

  fn contains_directory(&self, path: &LogicalPath) -> bool {
    self.directories.contains_key(path)
  }

  fn insert_directory(&mut self, path: LogicalPath, resolution: DirResolution) -> bool {
    match self.directories.entry(path) {
      Entry::Vacant(slot) => {
        slot.insert(resolution);
        true
      }
      Entry::Occupied(_) => false,
    }
  }

  fn remove_directory(&mut self, path: &LogicalPath) -> Option<DirResolution> {
    self.directories.remove(path)
  }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AttachEvent {
  pub(crate) dep: LogicalPath,
  pub(crate) raw: InternedPath,
  pub(crate) kind: FsEventKind,
}

pub(crate) struct SubscriptionDelta {
  #[cfg_attr(not(feature = "testing"), allow(dead_code))]
  pub(crate) added_files: Vec<LogicalPath>,
  #[cfg_attr(not(feature = "testing"), allow(dead_code))]
  pub(crate) added_directories: Vec<LogicalPath>,
  #[cfg_attr(not(feature = "testing"), allow(dead_code))]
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

  /// Apply incremental subscription diff to `WatcherManager`.
  ///
  /// - Removals run with zero JS `ignored` calls and zero filesystem syscalls.
  /// - Additions register each accepted path into its `DirectoryWatcher`
  ///   immediately after its `ignored` check completes, so mid-batch snapshots
  ///   and live events see already-registered files immediately.
  #[inline(never)]
  pub(crate) async fn update_with_start_time(
    &self,
    files: (Vec<InternedPath>, Vec<InternedPath>),
    directories: (Vec<InternedPath>, Vec<InternedPath>),
    missing: (Vec<InternedPath>, Vec<InternedPath>),
    start_time: SystemTime,
  ) -> Result<SubscriptionDelta> {
    let batch = UpdateBatch::new(self, system_time_to_millis(start_time));
    Ok(batch.apply(files, directories, missing).await)
  }
}
