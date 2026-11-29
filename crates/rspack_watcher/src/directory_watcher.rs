use std::time::SystemTime;

use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
use rspack_util::time::current_time;

use crate::{paths::*, time::*, watcher_manager::*};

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
    !self.logical_directories().is_empty()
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

  pub(crate) fn is_unused(&self) -> bool {
    self.watchers.is_empty()
      && self.files.is_empty()
      && self.directories.is_empty()
      && self.parent_context.is_none()
      && self.last_watch_event == 0
      && self.context_files.is_empty()
  }

  pub(crate) fn add_subscription(
    &mut self,
    key: &InternedPath,
    kind: WatcherSubKind,
    logical_path: &InternedPath,
    start_time: u64,
  ) {
    let subscriptions = self.watchers.entry(key.clone()).or_default();
    if !subscriptions
      .iter()
      .any(|sub| sub.kind == kind && &sub.logical_path == logical_path)
    {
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
        _ => record.time.map(|time| time.mtime).or(mtime),
      };
      record.time = None;
      record.reported = ReportedBaseline::Directory(dir_mtime);
    } else {
      self.clear_file(&dir, |record| record.clear_present());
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
}
