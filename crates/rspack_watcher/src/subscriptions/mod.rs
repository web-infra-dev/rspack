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
use smallvec::SmallVec;
use tracker::SubscriptionTracker;
pub(crate) use tracker::SubscriptionView;
use update::UpdateBatch;

use crate::{
  FsEvent,
  graph::{ExternalEntryKind, SubId},
  paths::{LogicalPath, LogicalPathMap, TargetPath, TargetRef},
  watcher_manager::WatcherManager,
};

/// Logical entry subscription kind (`files` vs `missing`), excluding internal
/// `DirHop` targets which are owned by directory resolutions.
#[derive(Clone, Copy)]
enum LogicalEntryKind {
  File,
  Missing,
}

#[derive(Clone)]
enum Resolution {
  Direct,
  Resolved(Arc<ResolvedTargets>),
}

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
}

#[derive(Clone, Default)]
struct LogicalSub {
  target_sub: Option<(TargetPath, SubId)>,
  hop_subs: SmallVec<[(TargetPath, SubId); 2]>,
  missing_dir_sub: Option<(TargetPath, SubId)>,
}

#[derive(Clone)]
struct StoredLogical {
  resolution: Resolution,
  subs: LogicalSub,
}

#[derive(Default)]
struct LogicalSubscriptions {
  files: LogicalPathMap<StoredLogical>,
  directories: LogicalPathMap<StoredLogical>,
  missing: LogicalPathMap<StoredLogical>,
}

impl LogicalSubscriptions {
  fn entry_map(&self, kind: LogicalEntryKind) -> &LogicalPathMap<StoredLogical> {
    match kind {
      LogicalEntryKind::File => &self.files,
      LogicalEntryKind::Missing => &self.missing,
    }
  }

  fn entry_map_mut(&mut self, kind: LogicalEntryKind) -> &mut LogicalPathMap<StoredLogical> {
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
    stored: StoredLogical,
  ) -> bool {
    match self.entry_map_mut(kind).entry(path) {
      Entry::Vacant(slot) => {
        slot.insert(stored);
        true
      }
      Entry::Occupied(_) => false,
    }
  }

  fn remove_entry(&mut self, kind: LogicalEntryKind, path: &LogicalPath) -> Option<StoredLogical> {
    self.entry_map_mut(kind).remove(path)
  }

  fn contains_directory(&self, path: &LogicalPath) -> bool {
    self.directories.contains_key(path)
  }

  fn insert_directory(&mut self, path: LogicalPath, stored: StoredLogical) -> bool {
    match self.directories.entry(path) {
      Entry::Vacant(slot) => {
        slot.insert(stored);
        true
      }
      Entry::Occupied(_) => false,
    }
  }

  fn remove_directory(&mut self, path: &LogicalPath) -> Option<StoredLogical> {
    self.directories.remove(path)
  }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AttachEvent {
  pub(crate) dep: LogicalPath,
  pub(crate) raw: FsEvent,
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
  pub(crate) dangling_links: Vec<(TargetPath, LogicalPath)>,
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

  fn watcher_tracker(&self, kind: ExternalEntryKind) -> &SubscriptionTracker {
    match kind {
      ExternalEntryKind::File | ExternalEntryKind::FileHop | ExternalEntryKind::DirHop => {
        &self.files
      }
      ExternalEntryKind::Missing => &self.missing,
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
    (self.manager.total_file_records(), logical_count)
  }

  #[cfg(feature = "testing")]
  pub(crate) fn context_index_len(&self) -> usize {
    self.manager.context_index_len()
  }

  /// Apply incremental subscription diff to `WatcherManager`.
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
