use std::time::SystemTime;

use rspack_paths::{InternedPath, InternedPathSet};
use rspack_util::time::current_time;

use super::{DirectoryWatcher, WatcherSubKind};
use crate::{
  FsEventKind,
  time::{FileTime, ReportedBaseline, mtime_accuracy, mtime_safe_time},
  watcher_manager::normalize_dir_path,
};

impl DirectoryWatcher {
  pub(crate) fn apply_scan_directory(
    &mut self,
    dir: &InternedPath,
    birthtime: SystemTime,
    mtime: Option<SystemTime>,
    initial: bool,
    min_dir_start_time: Option<u64>,
  ) -> (bool, Option<FsEventKind>) {
    if let Some(m) = mtime {
      mtime_accuracy(m);
    }
    let norm = normalize_dir_path(dir);
    let added = self.set_directory(&norm, birthtime, None, initial);
    if !added {
      return (false, None);
    }
    let safe_time = self
      .directory_safe_times
      .get(&norm)
      .copied()
      .unwrap_or_else(|| mtime_safe_time(birthtime));
    let target_safe_time = if initial
      && let Some(m) = mtime
      && (self.has_missing_sub(&norm) || (dir != &norm && self.has_missing_sub(dir)))
    {
      safe_time.max(mtime_safe_time(m))
    } else {
      safe_time
    };
    let target_fires = self
      .min_target_start_time(&norm)
      .or_else(|| {
        (dir != &norm)
          .then(|| self.min_target_start_time(dir))
          .flatten()
      })
      .is_some_and(|st| !initial || st <= target_safe_time);
    let dir_fires = min_dir_start_time.is_some_and(|st| !initial || st <= safe_time);
    if dir_fires {
      self.record_observed_dir_time(FileTime::from_safe_time(safe_time));
    }
    let emitted = target_fires || dir_fires;
    if emitted
      && let Some(m) = mtime
      && self.watchers.contains_key(&norm)
      && let Some(record) = self.files.get_mut(&norm)
      && let ReportedBaseline::Directory(existing) = record.reported
    {
      record.reported = ReportedBaseline::Directory(existing.or(Some(m)));
    }
    (true, emitted.then_some(FsEventKind::Change))
  }

  pub(crate) fn apply_scan_file(
    &mut self,
    path: &InternedPath,
    mtime: SystemTime,
    initial: bool,
    min_dir_start_time: Option<u64>,
  ) -> Option<FsEventKind> {
    if self.nested_watching {
      self.context_files.insert(path.clone());
    }
    let had_old = self.files.get(path).is_some_and(|rec| rec.time.is_some());
    if !self.set_file_time(path, mtime, initial, true) {
      return None;
    }
    let safe_time = self
      .files
      .get(path)
      .and_then(|rec| rec.time)
      .map_or_else(|| mtime_safe_time(mtime), |ft| ft.narrowed().safe_time);
    let target_fires = if !had_old {
      self
        .min_target_start_time(path)
        .is_some_and(|st| !initial || st <= safe_time)
    } else if !initial {
      self.has_file_or_missing_sub(path)
    } else {
      false
    };
    let dir_fires = min_dir_start_time.is_some_and(|st| !initial || st <= safe_time);
    (target_fires || dir_fires).then_some(FsEventKind::Change)
  }

  pub(crate) fn finish_initial_scan_and_collect_missing(
    &mut self,
    seen_paths: &InternedPathSet,
  ) -> Vec<InternedPath> {
    let finished_at = current_time();
    self.initial_scan = false;
    self.initial_scan_removed.clear();
    self.initial_scan_finished = finished_at;

    self
      .watchers
      .keys()
      .filter(|path| {
        *path != &self.path
          && !seen_paths.contains(*path)
          && !self.is_live_updated_during_scan(path)
          && self.has_unmasked_file_sub(path)
          && self
            .min_file_start_time(path)
            .is_some_and(|st| st <= finished_at)
      })
      .cloned()
      .collect()
  }

  pub(crate) fn collect_unreadable_initial_missing(
    &self,
    parent_missing_logicals: &InternedPathSet,
  ) -> Vec<InternedPath> {
    let finished_at = self.initial_scan_finished;
    let mut missing = Vec::new();
    let has_unmasked_dir = self.watchers.get(&self.path).is_some_and(|subs| {
      subs.iter().any(|sub| {
        sub.kind == WatcherSubKind::Directory
          && sub.start_time <= finished_at
          && !parent_missing_logicals.contains(&normalize_dir_path(&sub.logical_path))
      })
    });
    if has_unmasked_dir {
      missing.push(self.path.clone());
    }
    for path in self.watchers.keys() {
      if path != &self.path
        && self.has_unmasked_file_sub(path)
        && self
          .min_file_start_time(path)
          .is_some_and(|st| st <= finished_at)
      {
        missing.push(path.clone());
      }
    }
    missing
  }

  pub(crate) fn check_target_on_attach(
    &self,
    target: &InternedPath,
    kind: WatcherSubKind,
    logical_path: &InternedPath,
    start_time: u64,
  ) -> Option<FsEventKind> {
    let norm = normalize_dir_path(target);
    let safe_time = self
      .files
      .get(target)
      .and_then(|rec| rec.time)
      .map(|ft| ft.narrowed().safe_time)
      .or_else(|| {
        (start_time > 1)
          .then(|| self.directory_safe_times.get(&norm).copied())
          .flatten()
      })
      .unwrap_or(0);
    if safe_time > 0 {
      return (start_time > 0 && safe_time >= start_time).then_some(FsEventKind::Change);
    }
    if self.initial_scan {
      return self
        .initial_scan_removed
        .contains(&norm)
        .then_some(FsEventKind::Remove);
    }
    if !self.is_scanning() && !self.directories.contains(&norm) {
      let missing_on_attach = start_time <= self.initial_scan_finished
        || start_time <= self.removed_evicted_until
        || self
          .removed_times
          .get(&norm)
          .is_some_and(|&recorded_at| start_time <= recorded_at);
      if missing_on_attach
        && kind == WatcherSubKind::File
        && !self.has_missing_sub_for_logical(target, logical_path)
      {
        return Some(FsEventKind::Remove);
      }
    }
    None
  }

  pub(crate) fn collect_directory_attach_events(
    &mut self,
    start_time: u64,
    parent_has_missing_for_self: bool,
    dir_mtime: Option<SystemTime>,
  ) -> Vec<(InternedPath, FsEventKind)> {
    if !self.exists_on_disk {
      if !self.is_scanning()
        && !parent_has_missing_for_self
        && start_time <= self.initial_scan_finished
      {
        return vec![(self.path.clone(), FsEventKind::Remove)];
      }
      return Vec::new();
    }
    if start_time == 0 {
      return Vec::new();
    }

    let mut events = Vec::new();
    let mut emitted_paths = InternedPathSet::default();
    for (path, rec) in &self.files {
      if let Some(ft) = rec.time
        && ft.narrowed().safe_time >= start_time
        && emitted_paths.insert(path.clone())
      {
        events.push((path.clone(), FsEventKind::Change));
      }
    }
    let mut max_subdir_safe_time = 0u64;
    if start_time > 1 {
      for (dir, &safe_time) in &self.directory_safe_times {
        if safe_time >= start_time && emitted_paths.insert(dir.clone()) {
          max_subdir_safe_time = max_subdir_safe_time.max(safe_time);
          events.push((dir.clone(), FsEventKind::Change));
        }
      }
    }
    if max_subdir_safe_time > 0 {
      self.record_observed_dir_time(FileTime::from_safe_time(max_subdir_safe_time));
    }
    if events.is_empty() {
      let mut own_dir_changed = false;
      if start_time > 1
        && let Some(mtime) = dir_mtime
      {
        let dir_time = FileTime::initial(mtime);
        if dir_time.safe_time >= start_time {
          self.record_observed_dir_time(dir_time);
          own_dir_changed = true;
        }
      }
      if self.latest_directory_event_time() >= start_time || own_dir_changed {
        events.push((self.path.clone(), FsEventKind::Change));
      }
    }
    events
  }
}
