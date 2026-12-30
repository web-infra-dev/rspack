#![cfg_attr(any(target_os = "macos", target_os = "windows"), allow(dead_code))]

use std::sync::{Arc, Mutex};

use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use rspack_paths::{InternedPath, InternedPathMap};
use slotmap::SlotMap;

use super::{
  EventSink, OsEvent, WatchEventSource, WatchPlanError,
  common::{
    NativeWatchEntry, RouterState, canonical_dir_key, create_recommended_watcher,
    format_watcher_init_error, is_notify_path_gone, os_watch_path,
  },
};
use crate::{
  graph::{DirId, OsWatchId},
  paths::{normalize_dir_path, os_dir_path},
};

struct PendingRelease {
  dir_id: DirId,
  logical_path: InternedPath,
  canonical_path: InternedPath,
  watch_path: InternedPath,
  active: bool,
}

/// Linux / non-macOS-Unix native watch adapter backed by `inotify` (or `kqueue`).
///
/// Inotify watches are per-directory in the kernel and recursive mode only
/// expands into per-subdirectory watches in userspace, so every acquired
/// directory is registered incrementally as `NonRecursive` with path refcounting.
pub(crate) struct LinuxEventSource {
  watcher: Option<RecommendedWatcher>,
  init_error: Option<String>,
  sink: EventSink,
  router: Arc<Mutex<RouterState>>,
  watches: SlotMap<OsWatchId, NativeWatchEntry>,
  watched_refcounts: InternedPathMap<usize>,
  pending_acquire: Vec<OsWatchId>,
  pending_release: Vec<PendingRelease>,
}

impl LinuxEventSource {
  pub(crate) fn new(sink: EventSink) -> Self {
    let router = Arc::new(Mutex::new(RouterState::default()));
    let (watcher, init_error) =
      match create_recommended_watcher(Arc::clone(&router), Arc::clone(&sink)) {
        Ok(watcher) => (Some(watcher), None),
        Err(err) => (None, Some(format_watcher_init_error(&err))),
      };
    Self {
      watcher,
      init_error,
      sink,
      router,
      watches: SlotMap::with_key(),
      watched_refcounts: InternedPathMap::default(),
      pending_acquire: Vec::new(),
      pending_release: Vec::new(),
    }
  }

  fn install_direct(&mut self, id: OsWatchId) -> Result<(), WatchPlanError> {
    let Some(watcher) = &mut self.watcher else {
      return Ok(());
    };
    let Some(entry) = self.watches.get_mut(id) else {
      return Ok(());
    };
    if entry.active {
      return Ok(());
    }
    let dir_id = entry.dir_id;
    let canonical = entry.canonical_path.clone();
    let logical_path = entry.logical_path.clone();
    let watch_path = entry.watch_path.clone();

    {
      let mut router = self.router.lock().expect("router lock poisoned");
      router.insert(canonical.clone(), dir_id);
      if logical_path != canonical {
        router.insert(logical_path.clone(), dir_id);
      }
    }

    let count = self
      .watched_refcounts
      .entry(watch_path.clone())
      .or_insert(0);
    if *count == 0
      && let Err(err) = watcher.watch(
        os_dir_path(&watch_path).as_std_path(),
        RecursiveMode::NonRecursive,
      )
    {
      self.watched_refcounts.remove(&watch_path);
      {
        let mut router = self.router.lock().expect("router lock poisoned");
        router.remove(&canonical, dir_id);
        if logical_path != canonical {
          router.remove(&logical_path, dir_id);
        }
      }
      let gone = is_notify_path_gone(&logical_path, &err);
      (self.sink)(OsEvent::DirError { dir_id, gone });
      if !gone {
        return Err(WatchPlanError::Dir(
          dir_id,
          rspack_error::error!(err.to_string()),
        ));
      }
      return Ok(());
    }
    *count += 1;
    entry.active = true;
    Ok(())
  }

  fn uninstall_entry(&mut self, rel: PendingRelease) {
    if !rel.active {
      return;
    }
    {
      let mut router = self.router.lock().expect("router lock poisoned");
      router.remove(&rel.canonical_path, rel.dir_id);
      if rel.logical_path != rel.canonical_path {
        router.remove(&rel.logical_path, rel.dir_id);
      }
    }

    if let Some(count) = self.watched_refcounts.get_mut(&rel.watch_path) {
      *count = count.saturating_sub(1);
      if *count == 0 {
        self.watched_refcounts.remove(&rel.watch_path);
        if let Some(watcher) = &mut self.watcher
          && let Err(err) = watcher.unwatch(os_dir_path(&rel.watch_path).as_std_path())
          && !matches!(err.kind, notify::ErrorKind::WatchNotFound)
        {
          tracing::warn!(
            target: "rspack_watcher::event_source",
            path = ?rel.watch_path,
            "failed to unwatch path: {err:?}"
          );
        }
      }
    }
  }
}

impl WatchEventSource for LinuxEventSource {
  fn acquire(&mut self, dir_id: DirId, dir_path: InternedPath) -> OsWatchId {
    let logical_path = normalize_dir_path(&dir_path);
    let canonical_path = canonical_dir_key(&logical_path);
    let watch_path = os_watch_path(&logical_path, &canonical_path);
    let id = self.watches.insert(NativeWatchEntry {
      dir_id,
      logical_path,
      canonical_path,
      watch_path,
      active: false,
    });
    self.pending_acquire.push(id);
    id
  }

  fn release(&mut self, id: OsWatchId) {
    if let Some(entry) = self.watches.remove(id) {
      self.pending_release.push(PendingRelease {
        dir_id: entry.dir_id,
        logical_path: entry.logical_path,
        canonical_path: entry.canonical_path,
        watch_path: entry.watch_path,
        active: entry.active,
      });
    }
  }

  #[cfg(feature = "testing")]
  fn is_covered_by_recursive(&self, _id: OsWatchId) -> bool {
    false
  }

  fn fatal_error(&self) -> Option<rspack_error::Error> {
    self
      .init_error
      .as_deref()
      .map(|msg| rspack_error::error!("{msg}"))
  }

  fn flush_plan(&mut self) -> Result<(), Vec<WatchPlanError>> {
    if let Some(msg) = &self.init_error {
      self.pending_release.clear();
      self.pending_acquire.clear();
      return Err(vec![WatchPlanError::Global(rspack_error::error!("{msg}"))]);
    }
    let releases = std::mem::take(&mut self.pending_release);
    for rel in releases {
      self.uninstall_entry(rel);
    }
    let acquires = std::mem::take(&mut self.pending_acquire);
    let mut errors = Vec::new();
    for id in acquires {
      if let Err(err) = self.install_direct(id) {
        errors.push(err);
      }
    }
    if errors.is_empty() {
      Ok(())
    } else {
      Err(errors)
    }
  }

  fn close(&mut self) {
    self.init_error = None;
    self.pending_acquire.clear();
    self.pending_release.clear();
    self.watched_refcounts.clear();
    self.watches.clear();
    self.router.lock().expect("router lock poisoned").clear();
    self.watcher.take();
  }

  #[cfg(feature = "testing")]
  fn watched_paths(&self) -> Vec<InternedPath> {
    self.watched_refcounts.keys().cloned().collect()
  }
}
