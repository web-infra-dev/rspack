#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
use std::{borrow::Cow, path::Path, sync::Arc, time::SystemTime};

use dashmap::mapref::one::{Ref, RefMut};
use rspack_paths::{InternedPath, InternedPathDashMap};

use crate::directory_watcher::{DirectoryWatcher, WatcherSubKind};

#[derive(Clone, Default)]
pub struct DirectorySubscriptions {
  pub explicit: bool,
  pub parent: Option<InternedPath>,
}

pub trait ContextLookup {
  fn subscriptions(&self, path: &InternedPath) -> DirectorySubscriptions;
  fn logical_directories(&self, path: &InternedPath) -> Vec<InternedPath> {
    vec![path.clone()]
  }
}

pub fn normalize_dir_path(path: &InternedPath) -> InternedPath {
  let bytes = path.as_os_str().as_encoded_bytes();
  #[cfg(not(unix))]
  return if matches!(bytes.last(), Some(b'/' | b'\\')) {
    InternedPath::from(path.as_path().components().collect::<std::path::PathBuf>())
  } else {
    path.clone()
  };
  #[cfg(unix)]
  {
    if bytes.last() != Some(&b'/') {
      return path.clone();
    }
    let len = bytes
      .iter()
      .rposition(|&byte| byte != b'/')
      .map_or(1, |index| index + 1);
    InternedPath::from(Path::new(std::ffi::OsStr::from_bytes(&bytes[..len])))
  }
}

pub(crate) fn os_dir_path(path: &Path) -> Cow<'_, Path> {
  #[cfg(windows)]
  return Cow::Owned(path.components().collect());
  #[cfg(not(windows))]
  Cow::Borrowed(path)
}

pub(crate) enum MemberRemoval {
  /// Remove member completely (deleted from disk or unregistered below unwatched context).
  Clear { record_removed_time: bool },
  /// Keep `files` record because the path itself remains registered.
  KeepRegisteredFile,
  /// Detach parent context link from a still-explicitly-watched directory.
  DetachParentContext,
}

#[derive(Default)]
pub(crate) struct RemovedMembers {
  pub file: bool,
  pub directory: bool,
}

#[derive(Default)]
pub struct WatcherManager {
  pub directories: Arc<InternedPathDashMap<DirectoryWatcher>>,
}

impl WatcherManager {
  fn watcher_mut(&self, norm: &InternedPath) -> RefMut<'_, InternedPath, DirectoryWatcher> {
    self
      .directories
      .entry(norm.clone())
      .or_insert_with(|| DirectoryWatcher::new(norm.clone()))
  }

  pub fn get(&self, path: &InternedPath) -> Option<Ref<'_, InternedPath, DirectoryWatcher>> {
    self.directories.get(&normalize_dir_path(path))
  }

  pub(crate) fn update_watcher(
    &self,
    path: &InternedPath,
    update: impl FnOnce(&mut DirectoryWatcher),
  ) {
    let norm = normalize_dir_path(path);
    self.directories.remove_if_mut(&norm, |_, watcher| {
      update(watcher);
      watcher.is_unused()
    });
  }

  pub(crate) fn apply_subscription(
    &self,
    path: &InternedPath,
    kind: WatcherSubKind,
    start_time: Option<u64>,
  ) {
    match (kind, start_time) {
      (WatcherSubKind::Directory, Some(start_time)) => {
        self.watch_directory(path, start_time);
      }
      (WatcherSubKind::Directory, None) => self.unwatch_directory(path),
      (_, Some(start_time)) => {
        self.watch_file(path, kind, start_time);
      }
      (_, None) => self.unwatch_file(path, kind),
    }
  }

  pub fn watch_file(
    &self,
    path: &InternedPath,
    kind: WatcherSubKind,
    start_time: u64,
  ) -> Option<InternedPath> {
    let dir = DirectoryWatcher::owner(path)?;
    self
      .watcher_mut(&dir)
      .add_subscription(path, kind, path, start_time);
    Some(dir)
  }

  pub fn unwatch_file(&self, path: &InternedPath, kind: WatcherSubKind) {
    if let Some(dir) = DirectoryWatcher::owner(path) {
      self.update_watcher(&dir, |watcher| {
        watcher.remove_subscription(path, kind, path)
      });
    }
  }

  pub fn watch_directory(&self, dir: &InternedPath, start_time: u64) -> InternedPath {
    let norm = normalize_dir_path(dir);
    let mut watcher = self.watcher_mut(&norm);
    watcher.add_subscription(&norm, WatcherSubKind::Directory, dir, start_time);
    watcher.set_nested_watching(true);
    watcher.exists_on_disk = os_dir_path(&norm).is_dir();
    norm
  }

  pub fn unwatch_directory(&self, dir: &InternedPath) {
    self.update_watcher(dir, |watcher| {
      let watcher_path = watcher.path.clone();
      watcher.remove_subscription(&watcher_path, WatcherSubKind::Directory, dir);
      if !watcher.is_active_directory() {
        watcher.set_nested_watching(false);
      }
    });
  }

  pub(crate) fn clear_event_time(&self, path: &InternedPath) {
    self.update_watcher(path, |watcher| watcher.last_watch_event = 0);
  }

  pub(crate) fn event_time(&self, path: &InternedPath) -> Option<u64> {
    self
      .get(path)
      .map(|watcher| watcher.last_watch_event)
      .filter(|&time| time > 0)
  }

  pub(crate) fn set_last_watch_event(&self, path: &InternedPath, now: u64) {
    if let Some(mut watcher) = self.directories.get_mut(&normalize_dir_path(path))
      && watcher.is_active_directory()
    {
      watcher.last_watch_event = now;
    }
  }

  pub(crate) fn is_explicit_context(&self, path: &InternedPath) -> bool {
    self
      .get(path)
      .is_some_and(|watcher| watcher.has_explicit_directory_sub())
  }

  pub(crate) fn record_directory(
    &self,
    dir: &InternedPath,
    birthtime: SystemTime,
    mtime: Option<SystemTime>,
    initial: bool,
  ) -> bool {
    let norm = normalize_dir_path(dir);
    DirectoryWatcher::owner(&norm).is_some_and(|parent| {
      let added = self
        .watcher_mut(&parent)
        .set_directory(&norm, birthtime, mtime, initial);
      let mut child = self.watcher_mut(&norm);
      child.parent_context = Some(parent);
      child.exists_on_disk = true;
      child.set_nested_watching(true);
      added
    })
  }

  pub(crate) fn record_context_file(
    &self,
    path: &InternedPath,
    mtime: Option<SystemTime>,
    initial: bool,
    ignore_when_equal: bool,
  ) -> bool {
    let norm = normalize_dir_path(path);
    DirectoryWatcher::owner(&norm).is_some_and(|parent| {
      let mut watcher = self.watcher_mut(&parent);
      let updated =
        mtime.is_none_or(|time| watcher.set_file_time(&norm, time, initial, ignore_when_equal));
      watcher.context_files.insert(norm);
      updated
    })
  }

  pub(crate) fn clear_context_subdirectory(&self, path: &InternedPath) {
    let norm = normalize_dir_path(path);
    let mut was_directory = false;
    if let Some(parent) = DirectoryWatcher::owner(&norm) {
      self.update_watcher(&parent, |watcher| {
        was_directory = watcher.directories.remove(&norm);
        if was_directory {
          watcher.directory_safe_times.remove(&norm);
        }
      });
    }
    if was_directory {
      self.unsubscribe_parent(&norm);
    }
  }

  pub(crate) fn has_member(&self, path: &InternedPath) -> bool {
    let norm = normalize_dir_path(path);
    DirectoryWatcher::owner(&norm)
      .and_then(|dir| self.directories.get(&dir))
      .is_some_and(|watcher| {
        watcher.directories.contains(&norm) || watcher.context_files.contains(&norm)
      })
  }

  pub(crate) fn remove_member(
    &self,
    path: &InternedPath,
    initial: bool,
    removal: MemberRemoval,
  ) -> RemovedMembers {
    let norm = normalize_dir_path(path);
    let mut removed = RemovedMembers::default();
    if let Some(parent) = DirectoryWatcher::owner(&norm) {
      self.update_watcher(&parent, |watcher| match removal {
        MemberRemoval::Clear {
          record_removed_time,
        } => {
          removed.directory = watcher.directories.contains(&norm);
          removed.file = watcher.context_files.contains(&norm);
          watcher.set_missing(&norm, initial || !record_removed_time);
        }
        MemberRemoval::KeepRegisteredFile => {
          removed.directory = watcher.directories.remove(&norm);
          if removed.directory {
            watcher.directory_safe_times.remove(&norm);
          }
          removed.file = watcher.context_files.remove(&norm);
        }
        MemberRemoval::DetachParentContext => {
          removed.directory = watcher.directories.remove(&norm);
          if removed.directory {
            watcher.directory_safe_times.remove(&norm);
          }
        }
      });
    }
    if removed.directory || matches!(removal, MemberRemoval::DetachParentContext) {
      self.unsubscribe_parent(&norm);
    }
    removed
  }

  pub(crate) fn unsubscribe_parent(&self, path: &InternedPath) {
    self.update_watcher(path, |watcher| {
      watcher.parent_context = None;
      if !watcher.has_explicit_directory_sub() {
        watcher.set_nested_watching(false);
        watcher.last_watch_event = 0;
      }
    });
  }

  pub(crate) fn on_directory_removed(&self, dir: &InternedPath) {
    let mut removed_subdirs = Vec::new();
    self.update_watcher(dir, |watcher| {
      removed_subdirs = watcher.on_directory_removed();
    });
    for subdir in removed_subdirs {
      self.unsubscribe_parent(&subdir);
    }
  }
}

impl ContextLookup for WatcherManager {
  fn subscriptions(&self, path: &InternedPath) -> DirectorySubscriptions {
    self
      .get(path)
      .map_or_else(Default::default, |watcher| DirectorySubscriptions {
        explicit: watcher.has_explicit_directory_sub(),
        parent: watcher.parent_context.clone(),
      })
  }

  fn logical_directories(&self, path: &InternedPath) -> Vec<InternedPath> {
    self
      .get(path)
      .map_or_else(Vec::new, |watcher| watcher.logical_directories())
  }
}
