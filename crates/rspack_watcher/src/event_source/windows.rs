#![cfg_attr(not(target_os = "windows"), allow(dead_code))]

use std::sync::{Arc, Mutex};

use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
use slotmap::SlotMap;

use super::{
  EventSink, OsEvent, WatchEventSource, WatchPlanError,
  common::{
    NativeWatchEntry, RouterState, canonical_dir_key, create_recommended_watcher,
    format_watcher_init_error, is_notify_dir_gone, is_symlink_dir, os_watch_path,
  },
  watch_plan::{
    WatchPlanOps, apply_watch_plan, collect_transitioned_dirs, covering_recursive_watch,
    plan_limited_watches, record_invalidated_watches, snapshot_watch_coverage,
  },
};
use crate::{
  graph::{DirId, OsWatchId},
  paths::{normalize_dir_path, os_dir_path},
};

/// Matches watchpack's Windows `watcherLimit` (10000); `ReadDirectoryChangesW`
/// handles are independent per watched directory, so folding only kicks in once
/// active handles exceed the limit.
pub(crate) const DEFAULT_WINDOWS_WATCH_LIMIT: usize = 10_000;

/// Computes the desired Windows `ReadDirectoryChangesW` watch map within
/// `limit` handles, reusing active `Recursive` roots on the incremental fast
/// path so the 10% hysteresis buffer prevents oscillation around `limit`.
pub(crate) fn plan_windows_watches<F>(
  watches: &SlotMap<OsWatchId, NativeWatchEntry>,
  active_os_watches: &InternedPathMap<RecursiveMode>,
  limit: usize,
  is_symlink: F,
) -> InternedPathMap<(RecursiveMode, Vec<OsWatchId>)>
where
  F: FnMut(&InternedPath) -> bool,
{
  plan_limited_watches(watches, active_os_watches, limit, false, is_symlink)
}

/// Windows native watch adapter backed by `ReadDirectoryChangesW`.
///
/// Mirrors watchpack on Windows: reuses active `Recursive` roots on the fast
/// path up to `watch_limit` (default `10_000`) and folds excess directories via
/// `reduce_plan` with a 10% hysteresis buffer instead of promoting high-level
/// ancestors to `Recursive`.
pub(crate) struct WindowsEventSource {
  watcher: Option<RecommendedWatcher>,
  init_error: Option<String>,
  sink: EventSink,
  router: Arc<Mutex<RouterState>>,
  watches: SlotMap<OsWatchId, NativeWatchEntry>,
  watch_limit: usize,
  plan_dirty: bool,
  active_os_watches: InternedPathMap<RecursiveMode>,
  reinstall_paths: InternedPathSet,
}

impl WindowsEventSource {
  pub(crate) fn new(sink: EventSink) -> Self {
    Self::with_watch_limit(sink, DEFAULT_WINDOWS_WATCH_LIMIT)
  }

  pub(crate) fn with_watch_limit(sink: EventSink, watch_limit: usize) -> Self {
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
      watch_limit: watch_limit.max(1),
      plan_dirty: false,
      active_os_watches: InternedPathMap::default(),
      reinstall_paths: InternedPathSet::default(),
    }
  }

  fn build_desired_plan(&self) -> InternedPathMap<(RecursiveMode, Vec<OsWatchId>)> {
    plan_windows_watches(
      &self.watches,
      &self.active_os_watches,
      self.watch_limit,
      is_symlink_dir,
    )
  }
}

impl WatchEventSource for WindowsEventSource {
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
    self.plan_dirty = true;
    id
  }

  fn release(&mut self, id: OsWatchId) {
    if let Some(entry) = self.watches.remove(id) {
      let is_covered = self.active_os_watches.contains_key(&entry.watch_path)
        || covering_recursive_watch(&self.active_os_watches, &entry.watch_path).is_some();
      if is_covered {
        self.plan_dirty = true;
      }
    }
  }

  fn invalidate_watch_path(&mut self, dir_path: &InternedPath) {
    let logical_path = normalize_dir_path(dir_path);
    let canonical_path = canonical_dir_key(&logical_path);
    let watch_path = os_watch_path(&logical_path, &canonical_path);
    if record_invalidated_watches(
      &mut self.reinstall_paths,
      &self.active_os_watches,
      &logical_path,
      &canonical_path,
      &watch_path,
    ) {
      self.plan_dirty = true;
    }
  }

  #[cfg(feature = "testing")]
  fn is_covered_by_recursive(&self, id: OsWatchId) -> bool {
    self.watches.get(id).is_some_and(|entry| {
      covering_recursive_watch(&self.active_os_watches, &entry.watch_path).is_some()
    })
  }

  fn fatal_error(&self) -> Option<rspack_error::Error> {
    self
      .init_error
      .as_deref()
      .map(|msg| rspack_error::error!("{msg}"))
  }

  fn flush_plan(&mut self) -> Result<(), Vec<WatchPlanError>> {
    if let Some(msg) = &self.init_error {
      self.plan_dirty = false;
      return Err(vec![WatchPlanError::Global(rspack_error::error!("{msg}"))]);
    }
    if !self.plan_dirty {
      return Ok(());
    }
    self.plan_dirty = false;
    self
      .router
      .lock()
      .expect("router lock poisoned")
      .sync_from_entries(self.watches.values());

    let desired = self.build_desired_plan();
    let Some(mut watcher) = self.watcher.take() else {
      return Ok(());
    };

    let mut errors: Vec<WatchPlanError> = Vec::new();
    let sink = &self.sink;

    struct NotifyWatchOps<'a>(&'a mut RecommendedWatcher);
    impl WatchPlanOps for NotifyWatchOps<'_> {
      type Error = notify::Error;
      fn watch(&mut self, path: &InternedPath, mode: RecursiveMode) -> Result<(), Self::Error> {
        self.0.watch(os_dir_path(path).as_std_path(), mode)
      }
      fn unwatch(&mut self, path: &InternedPath) {
        if let Err(err) = self.0.unwatch(os_dir_path(path).as_std_path())
          && !matches!(err.kind, notify::ErrorKind::WatchNotFound)
        {
          tracing::warn!(
            target: "rspack_watcher::event_source",
            path = ?path,
            "failed to unwatch stale path: {err:?}"
          );
        }
      }
      fn is_dir_gone(&self, entry: &NativeWatchEntry, err: &Self::Error) -> bool {
        is_notify_dir_gone(entry, err)
      }
    }

    let before_coverage = snapshot_watch_coverage(&self.watches, &self.active_os_watches);
    let pending_reinstalls = self.reinstall_paths.clone();
    let mut ops = NotifyWatchOps(&mut watcher);
    let retained_fallback = apply_watch_plan(
      &mut self.active_os_watches,
      &desired,
      &mut self.reinstall_paths,
      &self.watches,
      &mut ops,
      |entry, err, gone| {
        (sink)(OsEvent::DirError {
          dir_id: entry.dir_id,
          gone,
        });
        if !gone {
          errors.push(WatchPlanError::Dir(
            entry.dir_id,
            rspack_error::error!(err.to_string()),
          ));
        }
      },
    );
    // Do not re-arm `plan_dirty` on fallback: retrying a failed watch on every
    // subsequent `flush_plan()` without a watch topology change loops endlessly.
    let _ = retained_fallback;

    self.watcher = Some(watcher);
    let reinstalled: InternedPathSet = pending_reinstalls
      .into_iter()
      .filter(|path| !self.reinstall_paths.contains(path))
      .collect();
    let transitioned = collect_transitioned_dirs(
      &before_coverage,
      &self.watches,
      &self.active_os_watches,
      &reinstalled,
    );
    if !transitioned.is_empty() {
      (self.sink)(OsEvent::RescanDirs(transitioned));
    }
    if errors.is_empty() {
      Ok(())
    } else {
      Err(errors)
    }
  }

  fn close(&mut self) {
    self.init_error = None;
    self.plan_dirty = false;
    self.active_os_watches.clear();
    self.reinstall_paths.clear();
    self.watches.clear();
    self.router.lock().expect("router lock poisoned").clear();
    self.watcher.take();
  }

  #[cfg(feature = "testing")]
  fn watched_paths(&self) -> Vec<InternedPath> {
    self.active_os_watches.keys().cloned().collect()
  }
}
