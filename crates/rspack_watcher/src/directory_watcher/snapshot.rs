use std::time::SystemTime;

use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
use rspack_util::time::current_time;

use super::ScanState;
use crate::{
  time::{FileRecord, FileTime, ReportedBaseline, fs_accuracy, mtime_accuracy, mtime_to_millis},
  watcher_manager::{normalize_dir_path, os_dir_path},
};

const MAX_REMOVED_ENTRIES: usize = 1024;
const REMOVED_RETENTION_MS: u64 = 600_000;

pub(crate) struct UnownedReset {
  pub(crate) detach_parent: bool,
}

pub(crate) enum NestedAttachPlan {
  None,
  RescanSelf,
  AttachSubdirs(Vec<InternedPath>),
}

/// Pure physical snapshot of a single target directory's observed files,
/// subdirectories, mtimes, and scan state, independent of subscription routes.
pub struct DirectorySnapshot {
  pub path: InternedPath,
  pub(crate) files: InternedPathMap<FileRecord>,
  pub directories: InternedPathSet,
  pub directory_safe_times: InternedPathMap<u64>,
  pub removed_times: InternedPathMap<u64>,
  removed_evicted_until: u64,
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

impl DirectorySnapshot {
  pub(crate) fn new(path: InternedPath) -> Self {
    let path = normalize_dir_path(&path);
    Self {
      exists_on_disk: os_dir_path(&path).is_dir(),
      path,
      files: Default::default(),
      directories: Default::default(),
      directory_safe_times: Default::default(),
      removed_times: Default::default(),
      removed_evicted_until: 0,
      nested_watching: false,
      last_watch_event: 0,
      observed_dir_time: None,
      context_files: Default::default(),
      parent_context: None,
      parent_watch_targets: Default::default(),
      watching_parent: false,
      scan: ScanState::new(),
    }
  }

  pub(crate) fn owner(path: &InternedPath) -> Option<InternedPath> {
    path
      .parent()
      .map(|parent| normalize_dir_path(&InternedPath::from(parent)))
  }

  pub(crate) fn scan(&self) -> &ScanState {
    &self.scan
  }

  pub(crate) fn scan_mut(&mut self) -> &mut ScanState {
    &mut self.scan
  }

  pub(crate) fn has_parent_watch_targets(&self) -> bool {
    !self.parent_watch_targets.is_empty()
  }

  pub(crate) fn has_physical_records(&self) -> bool {
    !self.files.is_empty()
      || !self.directories.is_empty()
      || !self.context_files.is_empty()
      || self.has_observed_activity()
  }

  pub fn set_nested_watching(&mut self, flag: bool) -> bool {
    std::mem::replace(&mut self.nested_watching, flag) != flag
  }

  pub(crate) fn disable_nested_watching(&mut self) {
    if self.set_nested_watching(false) {
      self.context_files.clear();
    }
  }

  /// Clears physical directory contents when a followed directory symlink is
  /// retargeted to a different canonical directory, preserving watch ownership.
  pub(crate) fn reset_for_retarget(&mut self) {
    self.files.clear();
    self.directories.clear();
    self.directory_safe_times.clear();
    self.context_files.clear();
    self.removed_times.clear();
    self.removed_evicted_until = 0;
    self.observed_dir_time = None;
    self.exists_on_disk = true;
    self.scan.cancel();
  }

  pub(crate) fn set_primary_parent_context(&mut self, parent: Option<InternedPath>) {
    self.parent_context = parent;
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

  pub(crate) fn detach_parent_watch_target_with_route(
    &mut self,
    child: &InternedPath,
    has_entry_route: bool,
  ) {
    self.parent_watch_targets.remove(child);
    if !self.nested_watching && !has_entry_route {
      self.files.remove(child);
    }
  }

  pub(crate) fn mark_watching_parent(&mut self) {
    self.watching_parent = true;
  }

  pub(crate) fn take_watching_parent(&mut self) -> bool {
    std::mem::take(&mut self.watching_parent)
  }

  pub(crate) fn record_observed_dir_time(&mut self, dir_time: FileTime) {
    if self
      .observed_dir_time
      .is_none_or(|prev| dir_time.narrowed().safe_time >= prev.narrowed().safe_time)
    {
      self.observed_dir_time = Some(dir_time);
    }
  }

  pub(crate) fn mark_watch_event(&mut self, ts: u64) {
    self.last_watch_event = self.last_watch_event.max(ts);
  }

  pub(crate) fn has_observed_activity(&self) -> bool {
    self.last_watch_event > 0 || self.observed_dir_time.is_some()
  }

  pub(crate) fn latest_directory_event_time(&self) -> u64 {
    let base = self.last_watch_event.max(self.removed_evicted_until).max(
      self
        .observed_dir_time
        .map_or(0, |ft| ft.narrowed().safe_time),
    );
    self.removed_times.values().copied().fold(base, u64::max)
  }

  pub(crate) fn was_removed_since(&self, norm: &InternedPath, start_time: u64) -> bool {
    start_time <= self.removed_evicted_until
      || self
        .removed_times
        .get(norm)
        .is_some_and(|&recorded_at| start_time <= recorded_at)
  }

  fn record_removal_timestamp(&mut self, norm: InternedPath) {
    let now = current_time();
    if self.removed_times.len() >= MAX_REMOVED_ENTRIES {
      let cutoff = now.saturating_sub(REMOVED_RETENTION_MS);
      self.removed_times.retain(|_, &mut recorded_at| {
        if recorded_at >= cutoff {
          true
        } else {
          self.removed_evicted_until = self.removed_evicted_until.max(recorded_at);
          false
        }
      });
      if self.removed_times.len() >= MAX_REMOVED_ENTRIES {
        for &recorded_at in self.removed_times.values() {
          self.removed_evicted_until = self.removed_evicted_until.max(recorded_at);
        }
        self.removed_times.clear();
      }
    }
    self.removed_times.insert(norm, now);
  }

  fn clear_removal_history(&mut self) {
    self.removed_times.clear();
    self.removed_evicted_until = 0;
  }

  pub(crate) fn record_context_file_if_nested(&mut self, path: &InternedPath) {
    if self.nested_watching {
      self.context_files.insert(path.clone());
    }
  }

  pub(crate) fn clear_file(&mut self, path: &InternedPath, clear: impl FnOnce(&mut FileRecord)) {
    if let Some(record) = self.files.get_mut(path) {
      clear(record);
      if record.is_empty() {
        self.files.remove(path);
      }
    }
  }

  pub(crate) fn remove_subdir(&mut self, norm: &InternedPath) -> bool {
    if self.directories.remove(norm) {
      self.directory_safe_times.remove(norm);
      true
    } else {
      false
    }
  }

  pub(crate) fn mark_reported_absent(&mut self, path: &InternedPath) {
    let record = self.files.entry(path.clone()).or_default();
    record.time = None;
    record.reported = ReportedBaseline::Absent;
  }

  pub(crate) fn record_reported_present(
    &mut self,
    path: &InternedPath,
    mtime: SystemTime,
    is_dir: bool,
  ) {
    let record = self.files.entry(path.clone()).or_default();
    record.reported = if is_dir {
      ReportedBaseline::Directory(Some(mtime))
    } else {
      ReportedBaseline::Present(mtime)
    };
    record.time = (!is_dir).then(|| FileTime::observed(mtime));
    self.removed_times.remove(path);
  }

  pub fn set_file_time(
    &mut self,
    path: &InternedPath,
    mtime: SystemTime,
    initial: bool,
    ignore_when_equal: bool,
  ) -> bool {
    if !initial
      && let Some(old) = self.files.get(path)
      && old.time.is_some_and(|time| time.mtime == mtime)
      && mtime_to_millis(mtime).saturating_add(mtime_accuracy(mtime)) < current_time()
    {
      return false;
    }
    let entry = self.files.entry(path.clone()).or_default();
    let updated = entry.set_time(mtime, initial, ignore_when_equal);
    if updated {
      self.removed_times.remove(path);
    }
    updated
  }

  pub(crate) fn set_directory_with_route(
    &mut self,
    dir: InternedPath,
    birthtime: SystemTime,
    mtime: Option<SystemTime>,
    initial: bool,
    has_entry_route: bool,
  ) -> bool {
    if dir == self.path || !self.directories.insert(dir.clone()) {
      return false;
    }
    self.context_files.remove(&dir);
    self.removed_times.remove(&dir);
    if has_entry_route {
      let record = self.files.entry(dir.clone()).or_default();
      let dir_mtime = match record.reported {
        ReportedBaseline::Directory(existing) => existing.or(mtime),
        _ => mtime,
      };
      record.time = None;
      record.reported = ReportedBaseline::Directory(dir_mtime);
    } else {
      self.clear_file(&dir, FileRecord::clear_present);
    }
    let now = current_time();
    let birth_ms = mtime_to_millis(birthtime);
    let safe_time = if initial {
      now.min(birth_ms).saturating_add(fs_accuracy())
    } else {
      now
    };
    self.directory_safe_times.insert(dir, safe_time);
    true
  }

  pub fn set_missing(&mut self, item: &InternedPath, initial: bool) -> bool {
    let norm = normalize_dir_path(item);
    self.scan.record_initial_removed(&norm);
    let was_dir = self.remove_subdir(&norm);
    let mut had_record = false;
    for key in [item, &norm] {
      had_record |= self.context_files.remove(key);
      self.clear_file(key, |record| {
        had_record |= record.time.is_some();
        record.clear_present();
      });
    }
    if (had_record || was_dir) && !initial {
      self.record_removal_timestamp(norm);
    }
    was_dir || had_record
  }

  fn clear_common_snapshot_state(&mut self) {
    self.last_watch_event = 0;
    self.observed_dir_time = None;
    self.directory_safe_times.clear();
    self.context_files.clear();
    self.clear_removal_history();
  }

  fn clear_snapshot_for_removal(&mut self) -> Vec<InternedPath> {
    let removed_dirs: Vec<_> = self.directories.drain().collect();
    self.files.retain(|_, record| {
      record.clear_present();
      !record.is_empty()
    });
    self.clear_common_snapshot_state();
    removed_dirs
  }

  pub fn on_directory_removed(&mut self) -> Vec<InternedPath> {
    self.exists_on_disk = false;
    self.scan.cancel();
    self.scan.clear_initial_removed();
    self.clear_snapshot_for_removal()
  }

  /// Clear snapshot state when `read_dir` fails during a scan, without canceling
  /// the active scan loop (`scanning` / `scan_again` / `scan_id`).
  pub(crate) fn clear_for_unreadable_scan(&mut self) -> Vec<InternedPath> {
    self.exists_on_disk = false;
    let removed_dirs = self.clear_snapshot_for_removal();
    self.scan.mark_initial_finished();
    removed_dirs
  }

  pub(crate) fn nested_child_dirs(&self) -> Vec<InternedPath> {
    self.directories.iter().cloned().collect()
  }

  pub(crate) fn nested_attach_plan(
    &self,
    turned_nested: bool,
    follow_symlinks: bool,
  ) -> NestedAttachPlan {
    if !turned_nested {
      return NestedAttachPlan::None;
    }
    if follow_symlinks {
      NestedAttachPlan::RescanSelf
    } else {
      NestedAttachPlan::AttachSubdirs(self.nested_child_dirs())
    }
  }

  pub(crate) fn reset_snapshot(&mut self) -> UnownedReset {
    self.files.clear();
    self.directories.clear();
    self.clear_common_snapshot_state();
    self.scan.cancel();
    self.scan.clear_initial_removed();
    UnownedReset {
      detach_parent: self.take_watching_parent(),
    }
  }
}
