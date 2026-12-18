use std::time::SystemTime;

use rspack_paths::InternedPath;
use rspack_util::time::current_time;

use super::{
  dir_node::DirNode,
  types::{ChildDirState, FileLinkTarget, NestedAttachPlan, SubId},
};
use crate::{
  paths::normalize_dir_path,
  time::{FileRecord, FileTime, ReportedBaseline, fs_accuracy, mtime_accuracy, mtime_to_millis},
};

const MAX_REMOVED_ENTRIES: usize = 1024;
const REMOVED_RETENTION_MS: u64 = 600_000;

impl DirNode {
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
    let base = self
      .last_watch_event
      .max(self.last_removal)
      .max(self.removed_evicted_until)
      .max(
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
    self.last_removal = self.last_removal.max(now);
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
    self.last_removal = 0;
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

  pub(crate) fn remove_subdir(
    &mut self,
    norm: &InternedPath,
    closed_subs: &mut Vec<SubId>,
  ) -> bool {
    let Some(prev) = self.directories.remove(norm) else {
      return false;
    };
    if let ChildDirState::Nested { sub } = prev {
      closed_subs.push(sub);
    }
    self.directory_safe_times.remove(norm);
    true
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

  pub fn set_directory(
    &mut self,
    dir_path: &InternedPath,
    birthtime: SystemTime,
    mtime: Option<SystemTime>,
    initial: bool,
    has_entry_sub: bool,
  ) -> bool {
    let dir = normalize_dir_path(dir_path);
    if dir == self.path || self.directories.contains_key(&dir) {
      return false;
    }
    self
      .directories
      .insert(dir.clone(), ChildDirState::KnownOnly);
    self.context_files.remove(&dir);
    self.removed_times.remove(&dir);
    if has_entry_sub {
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

  pub(crate) fn set_missing(
    &mut self,
    item: &InternedPath,
    initial: bool,
    closed_subs: &mut Vec<SubId>,
  ) -> bool {
    let norm = normalize_dir_path(item);
    if let Some(binding) = self.symlink_file_targets.remove(&norm)
      && let FileLinkTarget::Watched { sub, .. } = binding.target
    {
      closed_subs.push(sub);
    }
    self.scan.record_initial_removed(&norm);
    let was_dir = self.remove_subdir(&norm, closed_subs);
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

  #[cfg(feature = "testing")]
  pub fn set_missing_for_testing(&mut self, item: &InternedPath, initial: bool) -> bool {
    let mut closed = Vec::new();
    self.set_missing(item, initial, &mut closed)
  }

  fn clear_common_snapshot_state(&mut self, closed_subs: &mut Vec<SubId>) {
    for (_, binding) in self.symlink_file_targets.drain() {
      if let FileLinkTarget::Watched { sub, .. } = binding.target {
        closed_subs.push(sub);
      }
    }
    self.last_watch_event = 0;
    self.observed_dir_time = None;
    self.directory_safe_times.clear();
    self.context_files.clear();
    self.clear_removal_history();
  }

  fn clear_snapshot_for_removal(&mut self, closed_subs: &mut Vec<SubId>) -> Vec<InternedPath> {
    let mut removed_dirs = Vec::with_capacity(self.directories.len());
    for (dir, state) in self.directories.drain() {
      if let ChildDirState::Nested { sub } = state {
        closed_subs.push(sub);
      }
      removed_dirs.push(dir);
    }
    self.files.retain(|_, record| {
      record.clear_present();
      !record.is_empty()
    });
    self.clear_common_snapshot_state(closed_subs);
    removed_dirs
  }

  pub(crate) fn on_directory_removed(&mut self, closed_subs: &mut Vec<SubId>) -> Vec<InternedPath> {
    self.exists_on_disk = false;
    self.scan.cancel();
    self.scan.clear_initial_removed();
    self.clear_snapshot_for_removal(closed_subs)
  }

  #[cfg(feature = "testing")]
  pub fn on_directory_removed_for_testing(&mut self) -> Vec<InternedPath> {
    let mut closed = Vec::new();
    self.on_directory_removed(&mut closed)
  }

  /// Clear snapshot state when `read_dir` fails during a scan, without canceling
  /// the active scan loop (`scanning` / `scan_again` / `scan_id`).
  pub(crate) fn clear_for_unreadable_scan(
    &mut self,
    closed_subs: &mut Vec<SubId>,
  ) -> Vec<InternedPath> {
    self.exists_on_disk = false;
    let removed_dirs = self.clear_snapshot_for_removal(closed_subs);
    self.scan.mark_initial_finished();
    removed_dirs
  }

  pub(crate) fn nested_child_dirs(&self) -> Vec<InternedPath> {
    self.directories.keys().cloned().collect()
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

  /// Target events invalidate the intact link without re-resolving it. Only
  /// observing the link itself can replace or close its subscription.
  pub(crate) fn record_symlink_target_event(
    &mut self,
    link: &InternedPath,
    mtime: Option<SystemTime>,
  ) -> bool {
    let Some(binding) = self.symlink_file_targets.get_mut(link) else {
      return false;
    };
    if binding.target.watched_path().is_none() {
      return false;
    }
    let missing = mtime.is_none();
    if missing != binding.target_missing {
      let Some(time) = mtime.or_else(|| self.files.get(link)?.time.map(|time| time.mtime)) else {
        return false;
      };
      binding.target_missing = missing;
      self.record_reported_present(link, time, false);
    } else if !mtime.is_some_and(|time| self.set_file_time(link, time, false, false)) {
      return false;
    }
    self.scan.record_live_update(link);
    true
  }
}
