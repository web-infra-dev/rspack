mod tracker;
mod update;

use std::{
  collections::hash_map::Entry,
  sync::{Arc, Mutex, MutexGuard},
  time::SystemTime,
};

use rspack_error::Result;
use rspack_paths::{InternedPath, InternedPathMap};
use rspack_util::time::system_time_to_millis;
use tracker::SubscriptionTracker;
pub(crate) use tracker::SubscriptionView;
use update::UpdateBatch;

use crate::{FsEventKind, directory_watcher::WatcherSubKind, watcher_manager::WatcherManager};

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

#[derive(Clone)]
enum FileResolution {
  Direct,
  Targets(Arc<[InternedPath]>),
}

impl FileResolution {
  fn as_slice<'a>(&'a self, logical: &'a InternedPath) -> &'a [InternedPath] {
    match self {
      Self::Direct => std::slice::from_ref(logical),
      Self::Targets(targets) => targets,
    }
  }
}

#[derive(Clone)]
enum DirResolution {
  /// Unaliased directory where the logical path itself is the sole target and there are no hops.
  Direct,
  /// Symlink-resolved or target-filtered directory with an optional target and shared hops slice.
  Resolved {
    target: Option<InternedPath>,
    hops: Arc<[InternedPath]>,
  },
}

impl DirResolution {
  fn target<'a>(&'a self, logical: &'a InternedPath) -> Option<&'a InternedPath> {
    match self {
      Self::Direct => Some(logical),
      Self::Resolved { target, .. } => target.as_ref(),
    }
  }

  fn hops(&self) -> &[InternedPath] {
    match self {
      Self::Direct => &[],
      Self::Resolved { hops, .. } => hops,
    }
  }
}

#[derive(Default)]
struct LogicalSubscriptions {
  files: InternedPathMap<FileResolution>,
  directories: InternedPathMap<DirResolution>,
  missing: InternedPathMap<FileResolution>,
}

impl LogicalSubscriptions {
  fn entry_map(&self, kind: LogicalEntryKind) -> &InternedPathMap<FileResolution> {
    match kind {
      LogicalEntryKind::File => &self.files,
      LogicalEntryKind::Missing => &self.missing,
    }
  }

  fn entry_map_mut(&mut self, kind: LogicalEntryKind) -> &mut InternedPathMap<FileResolution> {
    match kind {
      LogicalEntryKind::File => &mut self.files,
      LogicalEntryKind::Missing => &mut self.missing,
    }
  }

  fn len(&self) -> usize {
    self.files.len() + self.directories.len() + self.missing.len()
  }

  fn contains_entry(&self, kind: LogicalEntryKind, path: &InternedPath) -> bool {
    self.entry_map(kind).contains_key(path)
  }

  fn insert_entry(
    &mut self,
    kind: LogicalEntryKind,
    path: InternedPath,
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

  fn remove_entry(
    &mut self,
    kind: LogicalEntryKind,
    path: &InternedPath,
  ) -> Option<FileResolution> {
    self.entry_map_mut(kind).remove(path)
  }

  fn contains_directory(&self, path: &InternedPath) -> bool {
    self.directories.contains_key(path)
  }

  fn insert_directory(&mut self, path: InternedPath, resolution: DirResolution) -> bool {
    match self.directories.entry(path) {
      Entry::Vacant(slot) => {
        slot.insert(resolution);
        true
      }
      Entry::Occupied(_) => false,
    }
  }

  fn remove_directory(&mut self, path: &InternedPath) -> Option<DirResolution> {
    self.directories.remove(path)
  }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AttachEvent {
  pub(crate) dep: InternedPath,
  pub(crate) raw: InternedPath,
  pub(crate) kind: FsEventKind,
}

pub(crate) struct SubscriptionDelta {
  #[cfg_attr(not(feature = "testing"), allow(dead_code))]
  pub(crate) added_files: Vec<InternedPath>,
  #[cfg_attr(not(feature = "testing"), allow(dead_code))]
  pub(crate) added_directories: Vec<InternedPath>,
  #[cfg_attr(not(feature = "testing"), allow(dead_code))]
  pub(crate) added_missing: Vec<InternedPath>,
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
