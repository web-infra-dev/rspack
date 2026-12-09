mod attach_scan;
mod scan_state;
mod snapshot;
mod subscriptions;

use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
pub(crate) use scan_state::{ScanMode, ScanState};
pub(crate) use snapshot::NestedAttachPlan;
pub(crate) use subscriptions::SubscriptionTable;

use crate::{
  time::{FileRecord, FileTime},
  watcher_manager::{normalize_dir_path, os_dir_path},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WatcherSubKind {
  File,
  Missing,
  Directory,
  DirectoryHop,
}

impl WatcherSubKind {
  pub(crate) fn is_file_level(self) -> bool {
    matches!(self, Self::File | Self::DirectoryHop)
  }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatcherSubscription {
  pub kind: WatcherSubKind,
  pub logical_path: InternedPath,
  pub start_time: u64,
}

/// Single-directory autonomous watcher state owning direct child file records,
/// direct child directory links, and direct subscriptions rooted in `self.path`.
pub struct DirectoryWatcher {
  pub path: InternedPath,
  pub(crate) files: InternedPathMap<FileRecord>,
  pub directories: InternedPathSet,
  pub directory_safe_times: InternedPathMap<u64>,
  pub removed_times: InternedPathMap<u64>,
  removed_evicted_until: u64,
  subs: SubscriptionTable,
  pub nested_watching: bool,
  pub exists_on_disk: bool,
  pub last_watch_event: u64,
  observed_dir_time: Option<FileTime>,
  pub context_files: InternedPathSet,
  pub parent_context: Option<InternedPath>,
  /// Direct child directories that asked this watcher to observe them
  /// (either absent child contexts waiting to appear or explicit directory symlinks).
  parent_watch_targets: InternedPathSet,
  /// Whether this directory watcher registered itself in its parent's `parent_watch_targets`.
  watching_parent: bool,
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
      subs: SubscriptionTable::default(),
      nested_watching: false,
      last_watch_event: 0,
      observed_dir_time: None,
      context_files: Default::default(),
      parent_context: None,
      parent_watch_targets: Default::default(),
      watching_parent: false,
      scan: ScanState::default(),
    }
  }

  pub(crate) fn owner(path: &InternedPath) -> Option<InternedPath> {
    path
      .parent()
      .map(|parent| normalize_dir_path(&InternedPath::from(parent)))
  }

  pub(crate) fn subs(&self) -> &SubscriptionTable {
    &self.subs
  }

  pub(crate) fn subs_mut(&mut self) -> &mut SubscriptionTable {
    &mut self.subs
  }

  pub(crate) fn scan(&self) -> &ScanState {
    &self.scan
  }

  pub(crate) fn scan_mut(&mut self) -> &mut ScanState {
    &mut self.scan
  }

  pub(crate) fn has_explicit_directory_sub(&self) -> bool {
    self.subs.has_directory(&self.path)
  }

  pub(crate) fn logical_directories(&self) -> Vec<InternedPath> {
    self.subs.logical_directories(&self.path)
  }

  pub(crate) fn min_directory_start_time(&self) -> Option<u64> {
    self.subs.min_directory_start_time(&self.path)
  }

  pub(crate) fn is_active_directory(&self) -> bool {
    self.has_explicit_directory_sub() || self.parent_context.is_some()
  }

  pub(crate) fn has_any_owner(&self) -> bool {
    !self.subs.is_empty() || self.parent_context.is_some() || !self.parent_watch_targets.is_empty()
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

  pub(crate) fn has_parent_watch_target(&self, child: &InternedPath) -> bool {
    self.parent_watch_targets.contains(child)
  }

  pub(crate) fn detach_parent_watch_target(&mut self, child: &InternedPath) {
    self.parent_watch_targets.remove(child);
    if !self.nested_watching && !self.subs.has_file_or_missing(child) {
      self.files.remove(child);
    }
  }

  pub(crate) fn mark_watching_parent(&mut self) {
    self.watching_parent = true;
  }

  pub(crate) fn take_watching_parent(&mut self) -> bool {
    std::mem::take(&mut self.watching_parent)
  }
}
