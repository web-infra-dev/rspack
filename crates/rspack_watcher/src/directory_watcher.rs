#![allow(dead_code)]

use std::{
  sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
  },
  time::SystemTime,
};

static NEXT_SCAN_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_scan_id() -> u64 {
  NEXT_SCAN_ID.fetch_add(1, Ordering::Relaxed)
}

use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
use rspack_util::time::current_time;
use tokio::sync::Notify;

use crate::{
  FsEventKind,
  time::{
    FileRecord, ReportedBaseline, fs_accuracy, mtime_accuracy, mtime_safe_time, mtime_to_millis,
  },
  watcher_manager::{normalize_dir_path, os_dir_path},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatcherSubKind {
  File,
  Missing,
  Directory,
}

#[derive(Clone, Copy)]
struct ScannedDirContext {
  initial: bool,
  within_window: bool,
  is_file_sub: bool,
  is_missing_sub: bool,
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
  pub watchers: InternedPathMap<Vec<WatcherSubscription>>,
  pub nested_watching: bool,
  pub exists_on_disk: bool,
  pub last_watch_event: u64,
  pub context_files: InternedPathSet,
  pub parent_context: Option<InternedPath>,
  /// Direct child directories that asked this watcher to observe them
  /// (either absent child contexts waiting to appear or explicit directory symlinks).
  pub(crate) parent_watch_targets: InternedPathSet,
  /// Whether this directory watcher registered itself in its parent's `parent_watch_targets`.
  pub(crate) watching_parent: bool,
  /// True until the first directory scan completes for this directory.
  pub(crate) initial_scan: bool,
  pub(crate) scan_id: u64,
  pub(crate) initial_scan_finished: u64,
  pub(crate) scanning: bool,
  pub(crate) active_target_scans: u32,
  pub(crate) scan_again: bool,
  pub(crate) scan_again_initial: bool,
  pub(crate) scan_notify: Arc<Notify>,
  pub(crate) live_updated_during_scan: InternedPathSet,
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
      watchers: Default::default(),
      nested_watching: false,
      last_watch_event: 0,
      context_files: Default::default(),
      parent_context: None,
      parent_watch_targets: Default::default(),
      watching_parent: false,
      initial_scan: true,
      scan_id: next_scan_id(),
      initial_scan_finished: 0,
      scanning: false,
      active_target_scans: 0,
      scan_again: false,
      scan_again_initial: false,
      scan_notify: Arc::new(Notify::new()),
      live_updated_during_scan: Default::default(),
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

  pub(crate) fn is_unused(&self) -> bool {
    !self.has_any_owner()
      && self.files.is_empty()
      && self.directories.is_empty()
      && self.context_files.is_empty()
      && self.last_watch_event == 0
  }

  pub(crate) fn cancel_scan(&mut self) {
    self.scan_id = next_scan_id();
    self.scanning = false;
    self.active_target_scans = 0;
    self.scan_again = false;
    self.scan_again_initial = false;
    self.live_updated_during_scan.clear();
    self.scan_notify.notify_waiters();
  }

  pub(crate) fn begin_directory_scan(&mut self) -> u64 {
    if self.active_target_scans == 0 {
      self.scan_id = next_scan_id();
    }
    self.scanning = true;
    self.scan_again = false;
    self.scan_again_initial = false;
    self.scan_id
  }

  pub(crate) fn is_scan_active(&self) -> bool {
    self.scanning || self.active_target_scans > 0
  }

  pub(crate) fn record_live_update(&mut self, path: &InternedPath) {
    if self.is_scan_active() {
      self.live_updated_during_scan.insert(path.clone());
    }
  }

  pub(crate) fn begin_target_scan(&mut self) {
    if !self.scanning && self.active_target_scans == 0 {
      self.live_updated_during_scan.clear();
    }
    self.active_target_scans += 1;
  }

  pub(crate) fn matches_scan_id(&self, scan_id: u64) -> bool {
    self.scan_id == scan_id
  }

  pub(crate) fn finish_target_scan(&mut self, scan_id: u64) {
    if self.matches_scan_id(scan_id) {
      self.active_target_scans = self.active_target_scans.saturating_sub(1);
      if !self.scanning && self.active_target_scans == 0 {
        self.live_updated_during_scan.clear();
      }
    }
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
      && (matches!(old.reported, ReportedBaseline::Present(_)) || self.context_files.contains(path))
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
    if had_record && !initial {
      let now = current_time();
      if self.removed_times.len() >= 1024 {
        self
          .removed_times
          .retain(|_, &mut recorded_at| recorded_at >= now.saturating_sub(600_000));
        if self.removed_times.len() >= 1024 {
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
    self.cancel_scan();
    let removed_dirs: Vec<_> = self.directories.drain().collect();
    self.files.retain(|_, record| {
      record.clear_present();
      !record.is_empty()
    });
    self.directory_safe_times.clear();
    self.context_files.clear();
    self.removed_times.clear();
    removed_dirs
  }

  /// Drop context-only file records when `nested_watching` transitions to false,
  /// keeping any records still owned by explicit `watchers` or `parent_watch_targets`.
  pub(crate) fn clear_context_only_records(&mut self) -> Vec<InternedPath> {
    let removed_dirs: Vec<_> = self.directories.drain().collect();
    self.directory_safe_times.clear();
    let context_files = std::mem::take(&mut self.context_files);
    for path in context_files {
      if !self.watchers.contains_key(&path) && !self.parent_watch_targets.contains(&path) {
        self.files.remove(&path);
      }
    }
    self.removed_times.clear();
    removed_dirs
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
    self.last_watch_event = 0;
    self.cancel_scan();
    *detach_parent = std::mem::take(&mut self.watching_parent);
    true
  }

  pub(crate) fn mark_missing_file_target(&mut self, path: &InternedPath) -> bool {
    let already_absent = self
      .files
      .get(path)
      .is_some_and(|rec| rec.reported == ReportedBaseline::Absent);
    if already_absent {
      return false;
    }
    let record = self.files.entry(path.clone()).or_default();
    record.time = None;
    record.reported = ReportedBaseline::Absent;
    true
  }

  pub(crate) fn apply_scanned_directory(
    &mut self,
    path: &InternedPath,
    birthtime: SystemTime,
    mtime: Option<SystemTime>,
    initial: bool,
    changed_since: Option<u64>,
    is_context_scan: bool,
  ) -> (bool, Option<FsEventKind>) {
    let is_file_sub = self.has_file_sub(path);
    let is_missing_sub = self.has_missing_sub(path);
    if let Some(m) = mtime {
      mtime_accuracy(m);
    } else {
      mtime_accuracy(birthtime);
    }

    let effective_time = if is_file_sub || is_missing_sub {
      mtime.map_or(birthtime, |m| m.max(birthtime))
    } else {
      birthtime
    };
    let within_window = changed_since.is_some_and(|since| mtime_safe_time(effective_time) >= since);

    let ctx = ScannedDirContext {
      initial,
      within_window,
      is_file_sub,
      is_missing_sub,
    };
    if is_context_scan {
      self.apply_scanned_context_directory(path, birthtime, mtime, ctx)
    } else {
      let event = self.apply_scanned_target_directory(path, mtime, ctx);
      (false, event)
    }
  }

  fn apply_scanned_context_directory(
    &mut self,
    path: &InternedPath,
    birthtime: SystemTime,
    mtime: Option<SystemTime>,
    ctx: ScannedDirContext,
  ) -> (bool, Option<FsEventKind>) {
    let subdir_norm = normalize_dir_path(path);
    let was_known_dir = self.directories.contains(&subdir_norm);
    let newly_appeared = !was_known_dir;
    let same_dir_mtime = was_known_dir
      && self.files.get(path).is_some_and(|rec| {
        matches!(rec.reported, ReportedBaseline::Directory(prev) if prev == mtime && prev.is_some())
      });
    let dir_changed = if ctx.initial {
      ctx.within_window
    } else if ctx.is_missing_sub && !ctx.is_file_sub {
      newly_appeared
    } else if newly_appeared {
      true
    } else {
      ctx.within_window && !same_dir_mtime
    };
    let baseline_mtime = if dir_changed { mtime } else { None };
    let added = self.set_directory(&subdir_norm, birthtime, baseline_mtime, ctx.initial);
    let event = dir_changed.then_some(if ctx.is_missing_sub && !ctx.is_file_sub {
      FsEventKind::Create
    } else {
      FsEventKind::Change
    });
    (added, event)
  }

  fn apply_scanned_target_directory(
    &mut self,
    path: &InternedPath,
    mtime: Option<SystemTime>,
    ctx: ScannedDirContext,
  ) -> Option<FsEventKind> {
    let prev_reported = self.files.get(path).map(|r| r.reported);
    let was_known_dir = matches!(prev_reported, Some(ReportedBaseline::Directory(_)));
    let already_reported_dir = matches!(prev_reported, Some(ReportedBaseline::Directory(Some(_))));
    let dir_changed = !already_reported_dir
      && (ctx.within_window || (!ctx.initial && !was_known_dir && ctx.is_missing_sub));
    let record = self.files.entry(path.clone()).or_default();
    let dir_mtime = match record.reported {
      ReportedBaseline::Directory(existing) => existing.or(if dir_changed { mtime } else { None }),
      _ if dir_changed => mtime,
      _ => None,
    };
    record.reported = ReportedBaseline::Directory(dir_mtime);
    record.time = None;
    if !dir_changed {
      return None;
    }
    if ctx.is_missing_sub {
      Some(FsEventKind::Create)
    } else if ctx.is_file_sub {
      Some(FsEventKind::Change)
    } else {
      None
    }
  }

  pub(crate) fn apply_scanned_file(
    &mut self,
    path: &InternedPath,
    mtime: SystemTime,
    initial: bool,
    observed: bool,
    changed_since: Option<u64>,
    is_context_scan: bool,
  ) -> Option<FsEventKind> {
    let is_file_sub = self.has_file_sub(path);
    let is_missing_sub = self.has_missing_sub(path);
    let prev_reported = self.files.get(path).map(|rec| rec.reported);
    let state_updated = self.set_file_time(path, mtime, !observed, true);
    if is_context_scan {
      self.context_files.insert(path.clone());
    }

    let safe_time = self
      .files
      .get(path)
      .and_then(|rec| rec.time)
      .map_or_else(|| mtime_safe_time(mtime), |time| time.narrowed().safe_time);
    let should_emit = if initial {
      changed_since.is_some_and(|since| safe_time >= since)
    } else {
      state_updated
    };

    if should_emit {
      let newly_present_file =
        !initial && is_file_sub && !matches!(prev_reported, Some(ReportedBaseline::Present(_)));
      let kind = if (is_missing_sub && !is_file_sub) || newly_present_file {
        FsEventKind::Create
      } else {
        FsEventKind::Change
      };
      if is_file_sub || is_missing_sub {
        self.files.entry(path.clone()).or_default().reported = ReportedBaseline::Present(mtime);
      }
      Some(kind)
    } else {
      if is_file_sub
        && let Some(record) = self.files.get_mut(path)
        && !matches!(record.reported, ReportedBaseline::Present(_))
      {
        record.reported = ReportedBaseline::Present(mtime);
      }
      None
    }
  }
}
