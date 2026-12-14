mod attach_scan;
mod scan_state;
mod snapshot;
mod subscribers;

use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
pub(crate) use scan_state::{ScanMode, ScanState};
pub(crate) use snapshot::NestedAttachPlan;
pub use subscribers::WatcherSubKind;
pub(crate) use subscribers::{DirectorySubscribers, EntrySubscriberTable};

use crate::{
  paths::LogicalPath,
  time::{FileRecord, FileTime},
  watcher_manager::{normalize_dir_path, os_dir_path},
};

/// How a [`DirectoryWatcher`] delegates observation to its parent directory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ParentWatchKind {
  #[default]
  None,
  /// Delegated while this directory does not exist on disk; detached once this
  /// directory arms its own OS watch (matching Watchpack's `parentWatcher.close()`).
  Absent,
  /// Retained even while this directory exists because it is an explicit
  /// directory symlink whose link entry lives in its parent directory.
  Symlink,
}

impl ParentWatchKind {
  pub(crate) fn is_active(self) -> bool {
    self != Self::None
  }
}

/// Single-directory autonomous watcher state owning direct child file records,
/// direct child directory links, own directory subscribers, and direct child entry subscribers.
pub struct DirectoryWatcher {
  pub path: InternedPath,
  pub(crate) files: InternedPathMap<FileRecord>,
  pub directories: InternedPathSet,
  pub directory_safe_times: InternedPathMap<u64>,
  pub removed_times: InternedPathMap<u64>,
  removed_evicted_until: u64,
  dir_subscribers: DirectorySubscribers,
  entry_subscribers: EntrySubscriberTable,
  pub nested_watching: bool,
  pub exists_on_disk: bool,
  pub last_watch_event: u64,
  observed_dir_time: Option<FileTime>,
  pub context_files: InternedPathSet,
  pub parent_context: Option<InternedPath>,
  /// Direct child directories that asked this watcher to observe them
  /// (either absent child directories waiting to appear or explicit directory symlinks).
  parent_watch_targets: InternedPathSet,
  /// Whether and why this directory watcher registered itself in its parent's `parent_watch_targets`.
  parent_watch: ParentWatchKind,
  scan: ScanState,
}

impl DirectoryWatcher {
  pub fn new(path: InternedPath) -> Self {
    let path = normalize_dir_path(&path);
    Self {
      exists_on_disk: os_dir_path(&path).is_dir(),
      path,
      files: Default::default(),
      directories: Default::default(),
      directory_safe_times: Default::default(),
      removed_times: Default::default(),
      removed_evicted_until: 0,
      dir_subscribers: DirectorySubscribers::default(),
      entry_subscribers: EntrySubscriberTable::default(),
      nested_watching: false,
      last_watch_event: 0,
      observed_dir_time: None,
      context_files: Default::default(),
      parent_context: None,
      parent_watch_targets: Default::default(),
      parent_watch: ParentWatchKind::None,
      scan: ScanState::new(),
    }
  }

  pub(crate) fn owner(path: &InternedPath) -> Option<InternedPath> {
    path
      .parent()
      .map(|parent| normalize_dir_path(&InternedPath::from(parent)))
  }

  pub(crate) fn dir_subscribers(&self) -> &DirectorySubscribers {
    &self.dir_subscribers
  }

  pub(crate) fn dir_subscribers_mut(&mut self) -> &mut DirectorySubscribers {
    &mut self.dir_subscribers
  }

  pub(crate) fn entry_subscribers(&self) -> &EntrySubscriberTable {
    &self.entry_subscribers
  }

  pub(crate) fn entry_subscribers_mut(&mut self) -> &mut EntrySubscriberTable {
    &mut self.entry_subscribers
  }

  pub(crate) fn scan(&self) -> &ScanState {
    &self.scan
  }

  pub(crate) fn scan_mut(&mut self) -> &mut ScanState {
    &mut self.scan
  }

  pub(crate) fn has_explicit_directory_sub(&self) -> bool {
    !self.dir_subscribers.is_empty()
  }

  pub(crate) fn logical_directories(&self) -> Vec<LogicalPath> {
    self.dir_subscribers.logical_paths()
  }

  pub(crate) fn min_directory_start_time(&self) -> Option<u64> {
    self.dir_subscribers.min_start_time()
  }

  pub(crate) fn is_active_directory(&self) -> bool {
    self.has_explicit_directory_sub() || self.parent_context.is_some()
  }

  pub(crate) fn has_any_subscriber(&self) -> bool {
    !self.dir_subscribers.is_empty() || !self.entry_subscribers.is_empty()
  }

  pub(crate) fn has_any_owner(&self) -> bool {
    self.has_any_subscriber()
      || self.parent_context.is_some()
      || !self.parent_watch_targets.is_empty()
  }

  pub(crate) fn is_unused(&self) -> bool {
    !self.has_any_owner()
      && self.files.is_empty()
      && self.directories.is_empty()
      && self.context_files.is_empty()
      && !self.has_observed_activity()
  }

  pub fn set_nested_watching(&mut self, flag: bool) -> bool {
    std::mem::replace(&mut self.nested_watching, flag) != flag
  }

  pub(crate) fn disable_nested_watching(&mut self) {
    if self.set_nested_watching(false) {
      self.context_files.clear();
    }
  }

  pub(crate) fn attach_parent_context(&mut self, parent: InternedPath) -> bool {
    self.parent_context = Some(parent);
    self.exists_on_disk = true;
    self.set_nested_watching(true)
  }

  pub(crate) fn clear_parent_context(&mut self) {
    self.parent_context = None;
  }

  pub(crate) fn mark_exists_on_disk(&mut self, exists: bool) {
    self.exists_on_disk = exists;
  }

  pub(crate) fn add_parent_watch_target(&mut self, child: InternedPath) {
    self.parent_watch_targets.insert(child);
  }

  pub(crate) fn has_parent_watch_targets(&self) -> bool {
    !self.parent_watch_targets.is_empty()
  }

  pub(crate) fn has_parent_watch_target(&self, child: &InternedPath) -> bool {
    self.parent_watch_targets.contains(child)
  }

  pub(crate) fn parent_watch_targets(&self) -> Vec<InternedPath> {
    self.parent_watch_targets.iter().cloned().collect()
  }

  pub(crate) fn detach_parent_watch_target(&mut self, child: &InternedPath) {
    self.parent_watch_targets.remove(child);
    if !self.nested_watching && !self.entry_subscribers.has_file_or_missing(child) {
      self.files.remove(child);
    }
  }

  pub(crate) fn is_delegated_to_parent(&self) -> bool {
    self.parent_watch == ParentWatchKind::Absent
  }

  pub(crate) fn has_symlink_parent_watch(&self) -> bool {
    self.parent_watch == ParentWatchKind::Symlink
  }

  pub(crate) fn set_parent_watch(&mut self, kind: ParentWatchKind) {
    self.parent_watch = kind;
  }

  pub(crate) fn clear_absent_parent_watch(&mut self) -> bool {
    if self.parent_watch == ParentWatchKind::Absent {
      self.parent_watch = ParentWatchKind::None;
      true
    } else {
      false
    }
  }

  pub(crate) fn clear_symlink_parent_watch(&mut self) -> bool {
    if self.parent_watch == ParentWatchKind::Symlink {
      self.parent_watch = ParentWatchKind::None;
      true
    } else {
      false
    }
  }

  pub(crate) fn take_parent_watch(&mut self) -> ParentWatchKind {
    std::mem::take(&mut self.parent_watch)
  }
}
