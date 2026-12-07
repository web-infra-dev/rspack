#![allow(dead_code)]

use std::{
  sync::atomic::{AtomicU64, Ordering},
  time::SystemTime,
};

static NEXT_SCAN_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_scan_id() -> u64 {
  NEXT_SCAN_ID.fetch_add(1, Ordering::Relaxed)
}

use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
use rspack_util::time::current_time;

use crate::{
  FsEventKind,
  time::{
    FileRecord, FileTime, ReportedBaseline, fs_accuracy, mtime_accuracy, mtime_safe_time,
    mtime_to_millis,
  },
  watcher_manager::{normalize_dir_path, os_dir_path},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatcherSubKind {
  File,
  Missing,
  Directory,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatcherSubscription {
  pub kind: WatcherSubKind,
  pub logical_path: InternedPath,
  pub start_time: u64,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ActiveScan {
  pub(crate) id: u64,
  pub(crate) scan_again: Option<bool>,
  pub(crate) live_updated: InternedPathSet,
}

/// Single-directory autonomous watcher state owning direct child file records,
/// direct child directory links, and direct subscriptions rooted in `self.path`.
pub struct DirectoryWatcher {
  pub path: InternedPath,
  pub(crate) files: InternedPathMap<FileRecord>,
  pub directories: InternedPathSet,
  pub directory_safe_times: InternedPathMap<u64>,
  pub removed_times: InternedPathMap<u64>,
  pub(crate) removed_evicted_until: u64,
  pub watchers: InternedPathMap<Vec<WatcherSubscription>>,
  pub nested_watching: bool,
  pub exists_on_disk: bool,
  pub last_watch_event: u64,
  pub(crate) observed_dir_time: Option<FileTime>,
  pub context_files: InternedPathSet,
  pub parent_context: Option<InternedPath>,
  /// Direct child directories that asked this watcher to observe them
  /// (either absent child contexts waiting to appear or explicit directory symlinks).
  pub(crate) parent_watch_targets: InternedPathSet,
  /// Whether this directory watcher registered itself in its parent's `parent_watch_targets`.
  pub(crate) watching_parent: bool,
  /// True until the first directory scan completes for this directory.
  pub(crate) initial_scan: bool,
  pub(crate) initial_scan_removed: InternedPathSet,
  pub(crate) initial_scan_finished: u64,
  pub(crate) active_scan: Option<ActiveScan>,
  #[cfg(feature = "testing")]
  pub(crate) last_scan_id: u64,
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
      watchers: Default::default(),
      nested_watching: false,
      last_watch_event: 0,
      observed_dir_time: None,
      context_files: Default::default(),
      parent_context: None,
      parent_watch_targets: Default::default(),
      watching_parent: false,
      initial_scan: true,
      initial_scan_removed: Default::default(),
      initial_scan_finished: 0,
      active_scan: None,
      #[cfg(feature = "testing")]
      last_scan_id: next_scan_id(),
    }
  }

  pub(crate) fn owner(path: &InternedPath) -> Option<InternedPath> {
    path
      .parent()
      .map(|parent| normalize_dir_path(&InternedPath::from(parent)))
  }

  pub(crate) fn owner_or_self(path: &InternedPath) -> InternedPath {
    Self::owner(path).unwrap_or_else(|| normalize_dir_path(path))
  }

  pub(crate) fn has_explicit_directory_sub(&self) -> bool {
    self.watchers.get(&self.path).is_some_and(|subs| {
      subs
        .iter()
        .any(|subscription| subscription.kind == WatcherSubKind::Directory)
    })
  }

  pub(crate) fn logical_directories(&self) -> Vec<InternedPath> {
    self
      .watchers
      .get(&self.path)
      .into_iter()
      .flatten()
      .filter(|subscription| subscription.kind == WatcherSubKind::Directory)
      .map(|subscription| subscription.logical_path.clone())
      .collect()
  }

  pub(crate) fn is_active_directory(&self) -> bool {
    self.has_explicit_directory_sub() || self.parent_context.is_some()
  }

  pub(crate) fn has_file_sub(&self, path: &InternedPath) -> bool {
    self
      .watchers
      .get(path)
      .is_some_and(|subs| subs.iter().any(|sub| sub.kind == WatcherSubKind::File))
  }

  pub(crate) fn has_missing_sub(&self, path: &InternedPath) -> bool {
    self
      .watchers
      .get(path)
      .is_some_and(|subs| subs.iter().any(|sub| sub.kind == WatcherSubKind::Missing))
  }

  pub(crate) fn has_file_or_missing_sub(&self, path: &InternedPath) -> bool {
    self.watchers.get(path).is_some_and(|subs| {
      subs
        .iter()
        .any(|sub| matches!(sub.kind, WatcherSubKind::File | WatcherSubKind::Missing))
    })
  }

  pub(crate) fn min_target_start_time(&self, path: &InternedPath) -> Option<u64> {
    self
      .watchers
      .get(path)
      .into_iter()
      .flatten()
      .filter(|sub| matches!(sub.kind, WatcherSubKind::File | WatcherSubKind::Missing))
      .map(|sub| sub.start_time)
      .min()
  }

  pub(crate) fn min_file_start_time(&self, path: &InternedPath) -> Option<u64> {
    self
      .watchers
      .get(path)
      .into_iter()
      .flatten()
      .filter(|sub| sub.kind == WatcherSubKind::File)
      .map(|sub| sub.start_time)
      .min()
  }

  pub(crate) fn min_directory_start_time(&self) -> Option<u64> {
    self
      .watchers
      .get(&self.path)
      .into_iter()
      .flatten()
      .filter(|sub| sub.kind == WatcherSubKind::Directory)
      .map(|sub| sub.start_time)
      .min()
  }

  pub(crate) fn has_any_owner(&self) -> bool {
    !self.watchers.is_empty()
      || self.parent_context.is_some()
      || !self.parent_watch_targets.is_empty()
  }

  pub(crate) fn record_observed_dir_time(&mut self, dir_time: FileTime) {
    if self
      .observed_dir_time
      .is_none_or(|prev| dir_time.narrowed().safe_time >= prev.narrowed().safe_time)
    {
      self.observed_dir_time = Some(dir_time);
    }
  }

  pub(crate) fn latest_directory_event_time(&self) -> u64 {
    let base = self.last_watch_event.max(self.removed_evicted_until).max(
      self
        .observed_dir_time
        .map_or(0, |ft| ft.narrowed().safe_time),
    );
    self.removed_times.values().copied().fold(base, u64::max)
  }

  pub(crate) fn is_unused(&self) -> bool {
    !self.has_any_owner()
      && self.files.is_empty()
      && self.directories.is_empty()
      && self.context_files.is_empty()
      && self.last_watch_event == 0
      && self.observed_dir_time.is_none()
  }

  pub(crate) fn is_scanning(&self) -> bool {
    self.active_scan.is_some()
  }

  pub(crate) fn has_scan_again(&self) -> bool {
    self
      .active_scan
      .as_ref()
      .is_some_and(|scan| scan.scan_again.is_some())
  }

  pub(crate) fn has_initial_scan_again(&self) -> bool {
    self
      .active_scan
      .as_ref()
      .is_some_and(|scan| scan.scan_again == Some(true))
  }

  pub(crate) fn is_live_updated_during_scan(&self, path: &InternedPath) -> bool {
    self
      .active_scan
      .as_ref()
      .is_some_and(|scan| scan.live_updated.contains(path))
  }

  #[cfg(feature = "testing")]
  pub(crate) fn scan_id(&self) -> u64 {
    self
      .active_scan
      .as_ref()
      .map_or(self.last_scan_id, |scan| scan.id)
  }

  pub(crate) fn cancel_scan(&mut self) {
    #[cfg(feature = "testing")]
    {
      self.last_scan_id = next_scan_id();
    }
    self.active_scan = None;
  }

  pub(crate) fn begin_directory_scan(&mut self) -> u64 {
    let id = next_scan_id();
    #[cfg(feature = "testing")]
    {
      self.last_scan_id = id;
    }
    self.active_scan = Some(ActiveScan {
      id,
      scan_again: None,
      live_updated: Default::default(),
    });
    id
  }

  pub(crate) fn request_scan_again(&mut self, initial: bool) {
    if let Some(scan) = &mut self.active_scan {
      scan.scan_again = Some(scan.scan_again.map_or(initial, |prev| prev && initial));
    }
  }

  pub(crate) fn finish_directory_scan(
    &mut self,
    scan_id: u64,
    allow_restart: bool,
  ) -> Option<(u64, bool)> {
    let active = self.active_scan.as_ref()?;
    if active.id != scan_id {
      return None;
    }
    if allow_restart && let Some(next_initial) = active.scan_again {
      let next_id = self.begin_directory_scan();
      return Some((next_id, next_initial));
    }
    self.active_scan = None;
    if allow_restart && self.initial_scan {
      self.initial_scan = false;
      self.initial_scan_removed.clear();
      self.initial_scan_finished = current_time();
    }
    None
  }

  pub(crate) fn record_live_update(&mut self, path: &InternedPath) {
    if let Some(scan) = &mut self.active_scan {
      scan.live_updated.insert(path.clone());
    }
  }

  pub(crate) fn matches_scan_id(&self, scan_id: u64) -> bool {
    self
      .active_scan
      .as_ref()
      .is_some_and(|scan| scan.id == scan_id)
  }

  pub(crate) fn add_subscription(
    &mut self,
    key: &InternedPath,
    kind: WatcherSubKind,
    logical_path: &InternedPath,
    start_time: u64,
  ) {
    let subscriptions = self.watchers.entry(key.clone()).or_default();
    if let Some(existing) = subscriptions
      .iter_mut()
      .find(|sub| sub.kind == kind && &sub.logical_path == logical_path)
    {
      existing.start_time = start_time;
    } else {
      subscriptions.push(WatcherSubscription {
        kind,
        logical_path: logical_path.clone(),
        start_time,
      });
    }
  }

  pub(crate) fn remove_subscription(
    &mut self,
    key: &InternedPath,
    kind: WatcherSubKind,
    logical_path: &InternedPath,
  ) {
    if let Some(subscriptions) = self.watchers.get_mut(key) {
      subscriptions.retain(|sub| !(sub.kind == kind && &sub.logical_path == logical_path));
      if subscriptions.is_empty() {
        self.watchers.remove(key);
      }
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
  ) -> bool {
    let dir = normalize_dir_path(dir_path);
    if dir == self.path || !self.directories.insert(dir.clone()) {
      return false;
    }
    self.context_files.remove(&dir);
    self.removed_times.remove(&dir);
    if self.watchers.contains_key(&dir) {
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
    if self.initial_scan {
      self.initial_scan_removed.insert(norm.clone());
    }
    let was_dir = self.directories.remove(&norm);
    if was_dir {
      self.directory_safe_times.remove(&norm);
    }
    let mut had_record = false;
    for key in [item, &norm] {
      had_record |= self.context_files.remove(key);
      self.clear_file(key, |record| {
        had_record |= record.time.is_some();
        record.clear_present();
      });
    }
    if (had_record || was_dir) && !initial {
      let now = current_time();
      if self.removed_times.len() >= 1024 {
        let cutoff = now.saturating_sub(600_000);
        self.removed_times.retain(|_, &mut recorded_at| {
          if recorded_at >= cutoff {
            true
          } else {
            self.removed_evicted_until = self.removed_evicted_until.max(recorded_at);
            false
          }
        });
        if self.removed_times.len() >= 1024 {
          for &recorded_at in self.removed_times.values() {
            self.removed_evicted_until = self.removed_evicted_until.max(recorded_at);
          }
          self.removed_times.clear();
        }
      }
      self.removed_times.insert(norm, now);
    }
    was_dir || had_record
  }

  pub fn set_nested_watching(&mut self, flag: bool) -> bool {
    std::mem::replace(&mut self.nested_watching, flag) != flag
  }

  pub fn on_directory_removed(&mut self) -> Vec<InternedPath> {
    self.exists_on_disk = false;
    self.last_watch_event = 0;
    self.observed_dir_time = None;
    self.cancel_scan();
    let removed_dirs: Vec<_> = self.directories.drain().collect();
    self.files.retain(|_, record| {
      record.clear_present();
      !record.is_empty()
    });
    self.directory_safe_times.clear();
    self.context_files.clear();
    self.removed_times.clear();
    self.removed_evicted_until = 0;
    self.initial_scan_removed.clear();
    removed_dirs
  }

  /// Clear snapshot state when `read_dir` fails during a scan, without canceling
  /// the active scan loop (`scanning` / `scan_again` / `scan_id`).
  pub(crate) fn clear_for_unreadable_scan(&mut self) -> Vec<InternedPath> {
    self.exists_on_disk = false;
    self.last_watch_event = 0;
    self.observed_dir_time = None;
    let removed_dirs: Vec<_> = self.directories.drain().collect();
    self.files.retain(|_, record| {
      record.clear_present();
      !record.is_empty()
    });
    self.directory_safe_times.clear();
    self.context_files.clear();
    self.removed_times.clear();
    self.removed_evicted_until = 0;
    self.initial_scan_removed.clear();
    self.initial_scan = false;
    self.initial_scan_finished = current_time();
    removed_dirs
  }

  pub(crate) fn nested_child_dirs(&self) -> Vec<InternedPath> {
    self.directories.iter().cloned().collect()
  }

  pub(crate) fn nested_attach_plan(
    &self,
    turned_nested: bool,
    follow_symlinks: bool,
  ) -> (bool, Vec<InternedPath>) {
    let rescan_self = turned_nested && follow_symlinks;
    let subdirs = if turned_nested && !rescan_self {
      self.nested_child_dirs()
    } else {
      Vec::new()
    };
    (rescan_self, subdirs)
  }

  pub(crate) fn reset_if_unowned(&mut self, detach_parent: &mut bool) -> bool {
    if self.has_any_owner() {
      return false;
    }
    self.files.clear();
    self.context_files.clear();
    self.directories.clear();
    self.directory_safe_times.clear();
    self.removed_times.clear();
    self.removed_evicted_until = 0;
    self.initial_scan_removed.clear();
    self.last_watch_event = 0;
    self.observed_dir_time = None;
    self.cancel_scan();
    *detach_parent = std::mem::take(&mut self.watching_parent);
    true
  }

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
          && self.has_file_sub(path)
          && !self.has_missing_sub(path)
          && self
            .min_file_start_time(path)
            .is_some_and(|st| st <= finished_at)
      })
      .cloned()
      .collect()
  }

  pub(crate) fn collect_unreadable_initial_missing(
    &self,
    parent_has_missing_for_self: bool,
  ) -> Vec<InternedPath> {
    let finished_at = self.initial_scan_finished;
    let mut missing = Vec::new();
    if self.has_explicit_directory_sub()
      && !parent_has_missing_for_self
      && self
        .min_directory_start_time()
        .is_some_and(|st| st <= finished_at)
    {
      missing.push(self.path.clone());
    }
    for path in self.watchers.keys() {
      if path != &self.path
        && self.has_file_sub(path)
        && !self.has_missing_sub(path)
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
      if missing_on_attach && kind == WatcherSubKind::File && !self.has_missing_sub(target) {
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
