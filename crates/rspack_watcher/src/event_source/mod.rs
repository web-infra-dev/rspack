pub(crate) mod common;
pub(crate) mod linux;
pub(crate) mod macos;
pub(crate) mod poll;
pub(crate) mod reduce_plan;
pub(crate) mod watch_plan;
pub(crate) mod windows;

use std::sync::Arc;
#[cfg(feature = "testing")]
use std::sync::Mutex;

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(crate) use linux::LinuxEventSource as NativeEventSource;
#[cfg(target_os = "macos")]
pub(crate) use macos::MacosEventSource as NativeEventSource;
use rspack_paths::InternedPath;
#[cfg(feature = "testing")]
use rspack_paths::InternedPathMap;
#[cfg(feature = "testing")]
use slotmap::SlotMap;
use smallvec::SmallVec;
#[cfg(target_os = "windows")]
pub(crate) use windows::WindowsEventSource as NativeEventSource;

#[cfg(feature = "testing")]
use crate::paths::normalize_dir_path;
use crate::{
  FsEventKind,
  graph::{DirId, OsWatchId},
};

/// Raw OS-level or poll-level notification routed to a specific [`DirId`].
#[derive(Debug, Clone)]
pub(crate) enum OsEvent {
  /// Event for a child entry inside `dir_id`, or `filename: None` when the
  /// directory itself requires a rescan (e.g. Windows nameless event or self-event).
  Entry {
    dir_id: DirId,
    filename: Option<String>,
    kind: FsEventKind,
    appeared: bool,
  },
  /// A remove or rename event coordinated across parent entries and any watched
  /// directories, symlink logical paths, or folded descendants at/below `event_path`.
  PathRemoved {
    event_path: InternedPath,
    filename: Option<String>,
    kind: FsEventKind,
    parent_dirs: SmallVec<[DirId; 2]>,
    self_dirs: SmallVec<[DirId; 1]>,
  },
  /// Watch installation failed or directory became unreachable.
  DirError { dir_id: DirId, gone: bool },
  /// A watched directory or folded ancestor path was removed or renamed on disk
  /// so any active OS watch rooted at or below it must be reinstalled if kept.
  PathInvalidated(InternedPath),
  /// Incremental rescan requested for directories whose OS watch coverage
  /// transitioned (e.g. folded into or unfolded from a recursive root).
  RescanDirs(Vec<DirId>),
  /// Event stream restarted or overflowed; active directories should rescan.
  RescanAll,
}

/// Error produced while applying the OS watch plan.
#[derive(Debug)]
pub(crate) enum WatchPlanError {
  /// Global watcher initialization or reset failure, not scoped to a directory.
  Global(rspack_error::Error),
  /// Per-directory watch registration failure.
  Dir(DirId, rspack_error::Error),
}

impl WatchPlanError {
  #[cfg(feature = "testing")]
  pub(crate) fn into_error(self) -> rspack_error::Error {
    match self {
      Self::Global(err) | Self::Dir(_, err) => err,
    }
  }
}

pub(crate) trait WatchEventSource: Send {
  fn acquire(&mut self, dir_id: DirId, dir_path: InternedPath) -> OsWatchId;
  fn release(&mut self, id: OsWatchId);
  /// Marks `dir_path` as replaced on disk so the next flush re-registers its OS
  /// watch even when the target path and mode appear unchanged.
  fn invalidate_watch_path(&mut self, _dir_path: &InternedPath) {}
  #[cfg(feature = "testing")]
  #[allow(dead_code)]
  fn is_covered_by_recursive(&self, id: OsWatchId) -> bool;
  /// Returns an unrecoverable backend initialization error if the event source
  /// failed to start.
  fn fatal_error(&self) -> Option<rspack_error::Error> {
    None
  }
  fn flush_plan(&mut self) -> Result<(), Vec<WatchPlanError>>;
  fn is_polling(&self) -> bool {
    false
  }
  fn on_scan_finished(&mut self, _dir_id: DirId) {}
  fn close(&mut self);
  #[cfg(feature = "testing")]
  fn watched_paths(&self) -> Vec<InternedPath>;
  #[cfg(feature = "testing")]
  fn set_acquire_log(&mut self, _log: Option<Arc<Mutex<Vec<InternedPath>>>>) {}
  #[cfg(feature = "testing")]
  fn route_test_notify(&self, _event: notify::Event, _sink: &(dyn Fn(OsEvent) + Send + Sync)) {}
}

#[cfg(feature = "testing")]
/// Deterministic in-memory event source for tests that inject `notify::Event` directly.
#[derive(Default)]
pub(crate) struct FakeEventSource {
  entries: SlotMap<OsWatchId, (DirId, InternedPath, InternedPath)>,
  by_path: InternedPathMap<Vec<DirId>>,
  router: Mutex<common::RouterState>,
  acquire_log: Option<Arc<Mutex<Vec<InternedPath>>>>,
}

#[cfg(feature = "testing")]
impl WatchEventSource for FakeEventSource {
  fn acquire(&mut self, dir_id: DirId, dir_path: InternedPath) -> OsWatchId {
    let logical = normalize_dir_path(&dir_path);
    let canonical = common::canonical_dir_key(&logical);
    let id = self
      .entries
      .insert((dir_id, logical.clone(), canonical.clone()));
    self
      .by_path
      .entry(logical.clone())
      .or_default()
      .push(dir_id);
    {
      let mut router = self.router.lock().expect("fake router lock poisoned");
      router.insert(canonical.clone(), dir_id);
      if logical != canonical {
        router.insert(logical.clone(), dir_id);
      }
    }
    if let Some(log) = &self.acquire_log {
      log.lock().expect("acquire log poisoned").push(logical);
    }
    id
  }

  fn release(&mut self, id: OsWatchId) {
    if let Some((dir_id, logical, canonical)) = self.entries.remove(id) {
      if let Some(dirs) = self.by_path.get_mut(&logical) {
        dirs.retain(|d| *d != dir_id);
        if dirs.is_empty() {
          self.by_path.remove(&logical);
        }
      }
      let mut router = self.router.lock().expect("fake router lock poisoned");
      router.remove(&canonical, dir_id);
      if logical != canonical {
        router.remove(&logical, dir_id);
      }
    }
  }

  fn is_covered_by_recursive(&self, _id: OsWatchId) -> bool {
    false
  }

  fn flush_plan(&mut self) -> Result<(), Vec<WatchPlanError>> {
    Ok(())
  }

  fn close(&mut self) {
    self.entries.clear();
    self.by_path.clear();
    self
      .router
      .lock()
      .expect("fake router lock poisoned")
      .clear();
  }

  #[cfg(feature = "testing")]
  fn watched_paths(&self) -> Vec<InternedPath> {
    self.by_path.keys().cloned().collect()
  }

  #[cfg(feature = "testing")]
  fn set_acquire_log(&mut self, log: Option<Arc<Mutex<Vec<InternedPath>>>>) {
    self.acquire_log = log;
  }

  #[cfg(feature = "testing")]
  fn route_test_notify(&self, event: notify::Event, sink: &(dyn Fn(OsEvent) + Send + Sync)) {
    common::route_notify_event(event, &self.router, sink);
  }
}

pub(crate) type EventSink = Arc<dyn Fn(OsEvent) + Send + Sync>;
