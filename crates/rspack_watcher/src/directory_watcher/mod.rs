mod attach_scan;
mod scan_state;
mod snapshot;

use std::{
  ops::{Deref, DerefMut},
  time::SystemTime,
};

use rspack_paths::InternedPath;
pub(crate) use scan_state::{ScanMode, ScanState};
pub(crate) use snapshot::{DirectorySnapshot, NestedAttachPlan, UnownedReset};

pub use crate::router::WatcherSubKind;
use crate::{paths::LogicalPath, router::DirRoutes, watcher_manager::normalize_dir_path};

/// Co-located per-directory slot (`DirSlot`) stored in `WatcherManager`'s
/// `DashMap`, pairing a pure physical [`DirectorySnapshot`] with its
/// subscription [`DirRoutes`] under a single shard lock.
pub struct DirectoryWatcher {
  snapshot: DirectorySnapshot,
  routes: DirRoutes,
}

impl Deref for DirectoryWatcher {
  type Target = DirectorySnapshot;

  fn deref(&self) -> &Self::Target {
    &self.snapshot
  }
}

impl DerefMut for DirectoryWatcher {
  fn deref_mut(&mut self) -> &mut Self::Target {
    &mut self.snapshot
  }
}

impl DirectoryWatcher {
  pub fn new(path: InternedPath) -> Self {
    Self {
      snapshot: DirectorySnapshot::new(path),
      routes: DirRoutes::default(),
    }
  }

  pub(crate) fn owner(path: &InternedPath) -> Option<InternedPath> {
    DirectorySnapshot::owner(path)
  }

  pub(crate) fn snapshot_mut(&mut self) -> &mut DirectorySnapshot {
    &mut self.snapshot
  }

  pub(crate) fn routes(&self) -> &DirRoutes {
    &self.routes
  }

  pub(crate) fn routes_mut(&mut self) -> &mut DirRoutes {
    &mut self.routes
  }

  pub(crate) fn has_explicit_directory_sub(&self) -> bool {
    self.routes.has_explicit_directory_sub()
  }

  pub(crate) fn logical_directories(&self) -> Vec<LogicalPath> {
    self.routes.logical_directories()
  }

  pub(crate) fn min_directory_start_time(&self) -> Option<u64> {
    self.routes.min_directory_start_time()
  }

  pub(crate) fn is_active_directory(&self) -> bool {
    self.routes.has_explicit_directory_sub() || self.snapshot.parent_context.is_some()
  }

  pub(crate) fn has_any_owner(&self) -> bool {
    self.routes.has_any_subscriber()
      || self.snapshot.parent_context.is_some()
      || self.snapshot.has_parent_watch_targets()
  }

  pub(crate) fn is_unused(&self) -> bool {
    !self.has_any_owner() && !self.snapshot.has_physical_records()
  }

  pub fn set_directory(
    &mut self,
    dir_path: &InternedPath,
    birthtime: SystemTime,
    mtime: Option<SystemTime>,
    initial: bool,
  ) -> bool {
    let dir = normalize_dir_path(dir_path);
    let has_entry_route = self.routes.entry_subscribers().contains(&dir);
    self
      .snapshot
      .set_directory_with_route(dir, birthtime, mtime, initial, has_entry_route)
  }

  pub(crate) fn detach_parent_watch_target(&mut self, child: &InternedPath) {
    let has_entry_route = self.routes.entry_subscribers().has_file_or_missing(child);
    self
      .snapshot
      .detach_parent_watch_target_with_route(child, has_entry_route);
  }

  pub(crate) fn reset_if_unowned(&mut self) -> Option<UnownedReset> {
    if self.has_any_owner() {
      return None;
    }
    Some(self.snapshot.reset_snapshot())
  }
}
