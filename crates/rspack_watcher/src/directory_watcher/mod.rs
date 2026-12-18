mod attach_scan;
mod snapshot;
mod subscribers;

use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
pub(crate) use snapshot::{NestedAttachPlan, RemovedSubdir};
pub use subscribers::WatcherSubKind;
pub(crate) use subscribers::{DirectorySubscribers, EntrySubscriberTable};

use crate::{
  paths::{LogicalPath, normalize_dir_path, os_dir_path},
  scan::ScanState,
  symlink_scope::{RealChain, ScopeId},
  time::{FileRecord, FileTime},
};

/// Single-directory autonomous watcher state owning direct child file records,
/// direct child directory links, own directory subscribers, and direct child entry subscribers.
pub struct DirectoryWatcher {
  pub path: InternedPath,
  pub(crate) files: InternedPathMap<FileRecord>,
  pub directories: InternedPathSet,
  pub(crate) dir_symlink_entries: InternedPathSet,
  pub(crate) followed_dir_symlinks: InternedPathMap<InternedPath>,
  pub directory_safe_times: InternedPathMap<u64>,
  pub removed_times: InternedPathMap<u64>,
  removed_evicted_until: u64,
  dir_subscribers: DirectorySubscribers,
  entry_subscribers: EntrySubscriberTable,
  pub nested_watching: bool,
  pub exists_on_disk: bool,
  pub last_watch_event: u64,
  observed_dir_time: Option<FileTime>,
  pub(crate) links: Option<Box<crate::context_links::DirectoryLinks>>,
  pub context_files: InternedPathSet,
  pub parent_context: Option<InternedPath>,
  pub(crate) symlink_parents: InternedPathSet,
  pub(crate) scope: Option<ScopeId>,
  pub(crate) real_chain: Option<RealChain>,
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
      dir_symlink_entries: Default::default(),
      followed_dir_symlinks: Default::default(),
      directory_safe_times: Default::default(),
      removed_times: Default::default(),
      removed_evicted_until: 0,
      dir_subscribers: DirectorySubscribers::default(),
      entry_subscribers: EntrySubscriberTable::default(),
      nested_watching: false,
      last_watch_event: 0,
      observed_dir_time: None,
      links: None,
      context_files: Default::default(),
      parent_context: None,
      symlink_parents: Default::default(),
      scope: None,
      real_chain: None,
      parent_watch_targets: Default::default(),
      watching_parent: false,
      scan: ScanState::new(),
    }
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
    self.has_explicit_directory_sub()
      || self.parent_context.is_some()
      || !self.symlink_parents.is_empty()
  }

  pub(crate) fn has_any_subscriber(&self) -> bool {
    !self.dir_subscribers.is_empty() || !self.entry_subscribers.is_empty()
  }

  pub(crate) fn has_any_owner(&self) -> bool {
    self.has_any_subscriber()
      || self.parent_context.is_some()
      || !self.symlink_parents.is_empty()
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
    if !flag {
      self.links = None;
    }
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

  pub(crate) fn attach_symlink_parent(&mut self, parent: InternedPath) -> bool {
    self.symlink_parents.insert(parent);
    self.exists_on_disk = true;
    self.set_nested_watching(true)
  }

  pub(crate) fn remove_symlink_parent(&mut self, parent: &InternedPath) {
    self.symlink_parents.remove(parent);
  }

  pub(crate) fn has_symlink_parent(&self) -> bool {
    !self.symlink_parents.is_empty()
  }

  pub(crate) fn record_dir_symlink_entry(&mut self, entry: InternedPath) {
    self.dir_symlink_entries.insert(entry);
  }

  pub(crate) fn is_dir_symlink_entry(&self, entry: &InternedPath) -> bool {
    self.dir_symlink_entries.contains(entry)
  }

  pub(crate) fn set_followed_dir_symlink(
    &mut self,
    entry: InternedPath,
    real: InternedPath,
  ) -> Option<InternedPath> {
    self.dir_symlink_entries.insert(entry.clone());
    self.followed_dir_symlinks.insert(entry, real)
  }

  pub(crate) fn take_followed_dir_symlinks(&mut self) -> Vec<(InternedPath, InternedPath)> {
    self.followed_dir_symlinks.drain().collect()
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
    if !self.nested_watching && !self.entry_subscribers.has_file_or_missing(child) {
      self.files.remove(child);
    }
  }

  pub(crate) fn is_watching_parent(&self) -> bool {
    self.watching_parent
  }

  pub(crate) fn mark_watching_parent(&mut self) {
    self.watching_parent = true;
  }

  pub(crate) fn take_watching_parent(&mut self) -> bool {
    std::mem::take(&mut self.watching_parent)
  }
}
