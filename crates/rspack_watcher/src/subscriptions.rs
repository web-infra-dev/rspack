use std::{ops::Deref, path::PathBuf, sync::Arc, time::SystemTime};

use dashmap::setref::multiple::RefMulti;
use rspack_error::Result;
use rspack_paths::{InternedPath, InternedPathDashSet};
use rspack_util::time::system_time_to_millis;

use crate::{
  TimeInfoEntries, directory_watcher::WatcherSubKind, time::disk_mtime,
  watcher_manager::WatcherManager,
};

#[derive(Debug, Default)]
pub(crate) struct SubscriptionTracker {
  pub(crate) all: InternedPathDashSet,
  pub(crate) added: InternedPathDashSet,
  pub(crate) removed: InternedPathDashSet,
}

impl SubscriptionTracker {
  fn reset_deltas(&self) {
    self.added.clear();
    self.removed.clear();
  }
}

pub(crate) struct AllSubscriptions<'a> {
  inner: Box<dyn Iterator<Item = RefMulti<'a, InternedPath>> + 'a>,
}

impl<'a> AllSubscriptions<'a> {
  fn new(
    files: &'a InternedPathDashSet,
    directories: &'a InternedPathDashSet,
    missing: &'a InternedPathDashSet,
  ) -> Self {
    let chain = files.iter().chain(directories.iter()).chain(missing.iter());
    Self {
      inner: Box::new(chain),
    }
  }
}

impl Iterator for AllSubscriptions<'_> {
  type Item = InternedPath;

  fn next(&mut self) -> Option<Self::Item> {
    self.inner.next().map(|v| v.deref().clone())
  }
}

/// Read-only view of explicit subscriptions consumed by `Analyzer::analyze`.
pub(crate) struct SubscriptionView<'a> {
  files: &'a SubscriptionTracker,
  directories: &'a SubscriptionTracker,
  missing: &'a SubscriptionTracker,
}

impl<'a> SubscriptionView<'a> {
  pub fn files(
    &self,
  ) -> (
    &'a InternedPathDashSet,
    &'a InternedPathDashSet,
    &'a InternedPathDashSet,
  ) {
    (&self.files.all, &self.files.added, &self.files.removed)
  }

  pub fn directories(
    &self,
  ) -> (
    &'a InternedPathDashSet,
    &'a InternedPathDashSet,
    &'a InternedPathDashSet,
  ) {
    (
      &self.directories.all,
      &self.directories.added,
      &self.directories.removed,
    )
  }

  pub fn missing(
    &self,
  ) -> (
    &'a InternedPathDashSet,
    &'a InternedPathDashSet,
    &'a InternedPathDashSet,
  ) {
    (
      &self.missing.all,
      &self.missing.added,
      &self.missing.removed,
    )
  }

  pub fn all(&self) -> impl Iterator<Item = InternedPath> + '_ {
    AllSubscriptions::new(&self.files.all, &self.directories.all, &self.missing.all)
  }
}

pub(crate) struct SubscriptionDelta {
  pub(crate) added_files: Vec<InternedPath>,
  pub(crate) added_directories: Vec<InternedPath>,
  pub(crate) added_missing: Vec<InternedPath>,
  pub(crate) deferred_prune: Vec<InternedPath>,
}

/// Top-level Watchpack subscription fanout (`WatchpackFileWatcher` /
/// `WatchpackDirectoryWatcher` logical sets) backed by `WatcherManager`.
pub(crate) struct WatchpackState {
  files: SubscriptionTracker,
  directories: SubscriptionTracker,
  missing: SubscriptionTracker,
  pub(crate) manager: Arc<WatcherManager>,
}

impl Default for WatchpackState {
  fn default() -> Self {
    Self::new(Arc::new(WatcherManager::default()))
  }
}

impl WatchpackState {
  pub(crate) fn new(manager: Arc<WatcherManager>) -> Self {
    Self {
      files: SubscriptionTracker::default(),
      directories: SubscriptionTracker::default(),
      missing: SubscriptionTracker::default(),
      manager,
    }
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
    }
  }

  pub(crate) fn collect_time_info_entries(&self) -> (TimeInfoEntries, TimeInfoEntries) {
    self.manager.collect_time_info_entries()
  }

  pub(crate) fn index_sizes(&self) -> (usize, usize) {
    (
      self.manager.total_file_records(),
      self.files.all.len() + self.directories.all.len() + self.missing.all.len(),
    )
  }

  #[cfg(feature = "testing")]
  pub(crate) fn context_index_len(&self) -> usize {
    self.manager.total_context_members()
  }

  /// Apply incremental subscription diff to `WatcherManager`.
  ///
  /// - Removals run with ZERO JS `ignored` calls and ZERO filesystem syscalls.
  /// - Additions register each accepted path into its `DirectoryWatcher`
  ///   immediately after its `ignored` check completes, so mid-batch snapshots
  ///   and live events see already-registered files immediately (#67/#73).
  #[inline(never)]
  pub(crate) async fn update_with_start_time(
    &self,
    files: (Vec<InternedPath>, Vec<InternedPath>),
    directories: (Vec<InternedPath>, Vec<InternedPath>),
    missing: (Vec<InternedPath>, Vec<InternedPath>),
    start_time: SystemTime,
    seed_file_mtimes: bool,
  ) -> Result<SubscriptionDelta> {
    let start_ms = system_time_to_millis(start_time);
    let mut base_dir: Option<PathBuf> = None;

    let added_dir_candidates: Vec<InternedPath> = directories
      .0
      .into_iter()
      .map(|path| absolutize_path(path, &mut base_dir))
      .collect();
    let defer_dir_prune = !added_dir_candidates.is_empty();

    // 1. Removals first — 0 JS `ignored` calls, 0 `lstat` calls.
    for path in files.1 {
      let path = absolutize_path(path, &mut base_dir);
      if self.files.all.remove(&path).is_some() {
        self.files.removed.insert(path.clone());
        self.manager.unwatch_file(&path, WatcherSubKind::File);
      }
    }

    for path in missing.1 {
      let path = absolutize_path(path, &mut base_dir);
      if self.missing.all.remove(&path).is_some() {
        self.missing.removed.insert(path.clone());
        self.manager.unwatch_file(&path, WatcherSubKind::Missing);
      }
    }

    let mut deferred_prune = Vec::new();
    for path in directories.1 {
      let path = absolutize_path(path, &mut base_dir);
      if self.directories.all.remove(&path).is_some() {
        self.directories.removed.insert(path.clone());
        if let Some(norm) = self.manager.unwatch_directory_inner(&path, defer_dir_prune) {
          deferred_prune.push(norm);
        }
      }
    }

    // 2. Additions — check `ignored`, then register immediately so each
    //    accepted path is live before later async `ignored` calls finish.
    let mut added_files = Vec::new();
    for path in files.0 {
      let path = absolutize_path(path, &mut base_dir);
      if self.files.all.contains(&path) {
        continue;
      }
      if self.manager.is_ignored_path(path.as_ref()).await {
        continue;
      }
      if self.files.all.insert(path.clone()) {
        self.files.added.insert(path.clone());
        self
          .manager
          .watch_file(&path, WatcherSubKind::File, start_ms);
        // Seed initial baseline synchronously before disk watch starts so
        // stale macOS FSEvents arriving immediately have a baseline, and
        // mid-batch snapshots (#67/#73) see the file immediately.
        if seed_file_mtimes && let Some(mtime) = disk_mtime(&path) {
          self.manager.set_file_time_if_absent(&path, mtime);
        }
        added_files.push(path);
      }
    }

    let mut added_directories = Vec::new();
    for path in added_dir_candidates {
      if self.directories.all.contains(&path) {
        continue;
      }
      if self.manager.is_ignored_path(path.as_ref()).await {
        continue;
      }
      if self.directories.all.insert(path.clone()) {
        self.directories.added.insert(path.clone());
        self.manager.watch_directory(&path, start_ms);
        added_directories.push(path);
      }
    }

    let mut added_missing = Vec::new();
    for path in missing.0 {
      let path = absolutize_path(path, &mut base_dir);
      if self.missing.all.contains(&path) {
        continue;
      }
      if self.manager.is_ignored_path(path.as_ref()).await {
        continue;
      }
      if self.missing.all.insert(path.clone()) {
        self.missing.added.insert(path.clone());
        self
          .manager
          .watch_file(&path, WatcherSubKind::Missing, start_ms);
        added_missing.push(path);
      }
    }

    Ok(SubscriptionDelta {
      added_files,
      added_directories,
      added_missing,
      deferred_prune,
    })
  }
}

fn absolutize_path(path: InternedPath, base_dir: &mut Option<PathBuf>) -> InternedPath {
  if path.is_absolute() {
    return path;
  }
  let dir = base_dir.get_or_insert_with(|| std::env::current_dir().unwrap_or_default());
  InternedPath::from(dir.join(path.as_ref()))
}
