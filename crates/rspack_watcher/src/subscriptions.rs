use std::{ops::Deref, path::PathBuf, sync::Arc, time::SystemTime};

use dashmap::setref::multiple::RefMulti;
use rspack_error::Result;
use rspack_paths::{InternedPath, InternedPathDashSet, InternedPathSet};
use rspack_util::{
  fx_hash::{FxHashMap, FxHashSet},
  time::system_time_to_millis,
};

use crate::{
  FsEventKind, TimeInfoEntries, TimeInfoEntry,
  directory_watcher::WatcherSubKind,
  time::{FileTime, ReportedBaseline, disk_mtime, metadata_mtime, mtime_safe_time, path_to_string},
  watcher_manager::{WatcherManager, normalize_dir_path, os_dir_path},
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
  #[cfg_attr(not(feature = "testing"), allow(dead_code))]
  pub(crate) added_files: Vec<InternedPath>,
  #[cfg_attr(not(feature = "testing"), allow(dead_code))]
  pub(crate) added_directories: Vec<InternedPath>,
  #[cfg_attr(not(feature = "testing"), allow(dead_code))]
  pub(crate) added_missing: Vec<InternedPath>,
  pub(crate) dirs_to_scan: Vec<InternedPath>,
  pub(crate) attach_events: Vec<(InternedPath, FsEventKind)>,
  pub(crate) deferred_prune: Vec<InternedPath>,
}

/// Logical subscription state (files, directories, missing) backed by `WatcherManager`.
pub(crate) struct SubscriptionState {
  files: SubscriptionTracker,
  directories: SubscriptionTracker,
  missing: SubscriptionTracker,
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
    collect_time_info_entries(&self.manager)
  }

  pub(crate) fn index_sizes(&self) -> (usize, usize) {
    (
      self
        .manager
        .directories
        .iter()
        .map(|entry| entry.files.len())
        .sum(),
      self.files.all.len() + self.directories.all.len() + self.missing.all.len(),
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

    let mut removed_files = Vec::new();
    for path in files.1 {
      let path = absolutize_path(path, &mut base_dir);
      if self.files.all.remove(&path).is_some() {
        self.files.removed.insert(path.clone());
        self
          .manager
          .remove_file_subscription(&path, WatcherSubKind::File);
        removed_files.push(path);
      }
    }

    let mut removed_missing = Vec::new();
    for path in missing.1 {
      let path = absolutize_path(path, &mut base_dir);
      if self.missing.all.remove(&path).is_some() {
        self.missing.removed.insert(path.clone());
        self
          .manager
          .remove_file_subscription(&path, WatcherSubKind::Missing);
        removed_missing.push(path);
      }
    }

    let mut removed_directories = Vec::new();
    for path in directories.1 {
      let path = absolutize_path(path, &mut base_dir);
      if self.directories.all.remove(&path).is_some() {
        self.directories.removed.insert(path.clone());
        self.manager.remove_directory_subscription(&path);
        removed_directories.push(path);
      }
    }

    let mut dirs_to_scan = Vec::new();
    let mut seen_scan_dirs = InternedPathSet::default();
    let mut attach_events = Vec::new();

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
        if let Some(outcome) = self
          .manager
          .attach_file(&path, WatcherSubKind::File, start_ms)
        {
          if outcome.needs_initial_scan && seen_scan_dirs.insert(outcome.dir.clone()) {
            dirs_to_scan.push(outcome.dir);
          }
          if let Some(event) = outcome.event {
            attach_events.push(event);
          }
        }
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
        let outcome = self.manager.attach_directory(&path, start_ms);
        attach_events.extend(outcome.events);
        if outcome.needs_initial_scan {
          if seen_scan_dirs.insert(outcome.norm.clone()) {
            dirs_to_scan.push(outcome.norm);
          }
        } else if !outcome.nested_subdirs.is_empty() {
          let (sub_dirs_to_scan, sub_events) = self.manager.attach_existing_nested_subdirs(
            &outcome.norm,
            outcome.nested_subdirs,
            start_ms,
          );
          attach_events.extend(sub_events);
          for sub in sub_dirs_to_scan {
            if seen_scan_dirs.insert(sub.clone()) {
              dirs_to_scan.push(sub);
            }
          }
        }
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
        if let Some(outcome) = self
          .manager
          .attach_file(&path, WatcherSubKind::Missing, start_ms)
        {
          if outcome.needs_initial_scan && seen_scan_dirs.insert(outcome.dir.clone()) {
            dirs_to_scan.push(outcome.dir);
          }
          if let Some(event) = outcome.event {
            attach_events.push(event);
          }
        }
        added_missing.push(path);
      }
    }

    let mut deferred_prune = Vec::new();
    for path in removed_directories {
      if let Some(norm) = self.manager.prune_directory(&path, defer_dir_prune).await {
        deferred_prune.push(norm);
      }
    }
    for path in removed_files {
      self.manager.prune_file_record(&path, WatcherSubKind::File);
    }
    for path in removed_missing {
      self
        .manager
        .prune_file_record(&path, WatcherSubKind::Missing);
    }

    Ok(SubscriptionDelta {
      added_files,
      added_directories,
      added_missing,
      dirs_to_scan,
      attach_events,
      deferred_prune,
    })
  }
}

/// Single-pass time-info snapshot over `DirectoryWatcher` instances.
/// Acquires each shard once without nesting locks or performing per-file parent lookups.
pub(crate) fn collect_time_info_entries(
  manager: &WatcherManager,
) -> (TimeInfoEntries, TimeInfoEntries) {
  struct DirSummary {
    norm: InternedPath,
    logical_dirs: Vec<InternedPath>,
    exists_on_disk: bool,
    file_exists_on_disk: bool,
    safe_time: u64,
  }

  let dir_count = manager.directories.len();
  let mut file_timestamps = TimeInfoEntries::with_capacity(dir_count * 4);
  let mut dir_summaries: FxHashMap<InternedPath, DirSummary> =
    FxHashMap::with_capacity_and_hasher(dir_count, Default::default());
  let mut dw_safe_times: Vec<(InternedPath, u64)> = Vec::with_capacity(dir_count);
  let mut missing_dir_entries: Vec<InternedPath> = Vec::new();
  let mut non_nested_dirs: Vec<InternedPath> = Vec::new();
  let mut untracked_files: Vec<(InternedPath, InternedPath)> = Vec::new();
  let mut has_absent_summary = false;

  for entry in manager.directories.iter() {
    let dw = entry.value();
    let mut local_safe_time = dw.latest_directory_event_time();

    let mut exported_files = InternedPathSet::default();
    for (path, rec) in &dw.files {
      if let Some(ft) = rec.time {
        let ft = ft.narrowed();
        local_safe_time = local_safe_time.max(ft.safe_time);
        file_timestamps.push((path_to_string(path.as_path()), ft.to_time_info_entry()));
        exported_files.insert(path.clone());
      }
    }

    for (path, subs) in &dw.watchers {
      if path == &dw.path || exported_files.contains(path) {
        continue;
      }
      let has_file = subs.iter().any(|s| s.kind == WatcherSubKind::File);
      let has_missing = subs.iter().any(|s| s.kind == WatcherSubKind::Missing);
      if !has_file && !has_missing {
        continue;
      }
      let norm = normalize_dir_path(path);
      if dw.directories.contains(&norm)
        || dw
          .files
          .get(path)
          .is_some_and(|rec| matches!(rec.reported, ReportedBaseline::Directory(_)))
      {
        missing_dir_entries.push(path.clone());
        continue;
      }
      if has_missing && !has_file {
        file_timestamps.push((path_to_string(path.as_path()), TimeInfoEntry::Null));
      } else {
        untracked_files.push((dw.path.clone(), path.clone()));
      }
    }

    if !dw.nested_watching {
      for subdir in &dw.directories {
        non_nested_dirs.push(subdir.clone());
      }
    }

    if local_safe_time > 0 {
      dw_safe_times.push((dw.path.clone(), local_safe_time));
    }

    if dw.is_active_directory() {
      let mut logical_dirs = dw.logical_directories();
      if (dw.parent_context.is_some() || logical_dirs.is_empty())
        && !logical_dirs.contains(&dw.path)
      {
        logical_dirs.push(dw.path.clone());
      }
      if !dw.exists_on_disk {
        has_absent_summary = true;
      }
      dir_summaries.insert(
        dw.path.clone(),
        DirSummary {
          norm: dw.path.clone(),
          logical_dirs,
          exists_on_disk: dw.exists_on_disk,
          file_exists_on_disk: false,
          safe_time: local_safe_time,
        },
      );
    }
  }

  for (dw_path, path) in untracked_files {
    let info = disk_mtime(&path)
      .map(FileTime::initial)
      .map_or(TimeInfoEntry::Null, |ft| {
        if ft.safe_time > 0 {
          dw_safe_times.push((dw_path, ft.safe_time));
        }
        ft.to_time_info_entry()
      });
    file_timestamps.push((path_to_string(path.as_path()), info));
  }

  if has_absent_summary {
    for summary in dir_summaries.values_mut() {
      if !summary.exists_on_disk {
        let os_path = os_dir_path(&summary.norm);
        match std::fs::metadata(&os_path) {
          Ok(meta) if meta.is_dir() => {
            if let Some(mtime) = metadata_mtime(&meta) {
              summary.exists_on_disk = true;
              summary.safe_time = summary.safe_time.max(mtime_safe_time(mtime));
              if summary.safe_time > 0 {
                dw_safe_times.push((summary.norm.clone(), summary.safe_time));
              }
            }
          }
          Ok(_) => {
            summary.file_exists_on_disk = true;
          }
          Err(_) => {
            summary.file_exists_on_disk = std::fs::symlink_metadata(&os_path).is_ok();
          }
        }
      }
    }
  }

  let mut seen_existence_dirs = InternedPathSet::default();
  for path in missing_dir_entries {
    let norm = normalize_dir_path(&path);
    let suppress = dir_summaries
      .get(&norm)
      .is_some_and(|summary| summary.logical_dirs.contains(&path) && !summary.file_exists_on_disk);
    if !suppress && seen_existence_dirs.insert(path.clone()) {
      file_timestamps.push((
        path_to_string(path.as_path()),
        TimeInfoEntry::ExistenceOnlyTimeEntry,
      ));
    }
  }

  for subdir in non_nested_dirs {
    if !dir_summaries.contains_key(&subdir) && seen_existence_dirs.insert(subdir.clone()) {
      file_timestamps.push((
        path_to_string(subdir.as_path()),
        TimeInfoEntry::ExistenceOnlyTimeEntry,
      ));
    }
  }

  for (dw_path, safe_time) in dw_safe_times {
    for ancestor in dw_path.ancestors() {
      let norm = normalize_dir_path(&InternedPath::from(ancestor));
      if let Some(summary) = dir_summaries.get_mut(&norm)
        && summary.exists_on_disk
      {
        summary.safe_time = summary.safe_time.max(safe_time);
      }
    }
  }

  let present_file_names: FxHashSet<String> = if dir_summaries
    .values()
    .any(|s| !s.exists_on_disk && s.file_exists_on_disk)
  {
    file_timestamps
      .iter()
      .filter(|(_, entry)| !matches!(entry, TimeInfoEntry::Null))
      .map(|(name, _)| name.clone())
      .collect()
  } else {
    FxHashSet::default()
  };

  let mut directory_timestamps = TimeInfoEntries::with_capacity(dir_summaries.len());
  for summary in dir_summaries.into_values() {
    for logical in summary.logical_dirs {
      let name = path_to_string(logical.as_path());
      if summary.exists_on_disk {
        file_timestamps.push((name.clone(), TimeInfoEntry::ExistenceOnlyTimeEntry));
        directory_timestamps.push((
          name,
          TimeInfoEntry::OnlySafeTimeEntry {
            safe_time: summary.safe_time,
          },
        ));
      } else {
        if !(summary.file_exists_on_disk && present_file_names.contains(&name)) {
          file_timestamps.push((name.clone(), TimeInfoEntry::Null));
        }
        directory_timestamps.push((name, TimeInfoEntry::Null));
      }
    }
  }

  (file_timestamps, directory_timestamps)
}

fn absolutize_path(path: InternedPath, base_dir: &mut Option<PathBuf>) -> InternedPath {
  if path.is_absolute() {
    return path;
  }
  let dir = base_dir.get_or_insert_with(|| std::env::current_dir().unwrap_or_default());
  InternedPath::from(dir.join(path.as_ref()))
}
