//! Internal test support for the watcher.

use std::{
  sync::{Arc, Mutex},
  time::{Instant, SystemTime},
};

use notify::{Event, RecursiveMode};
use rspack_paths::{InternedPath, InternedPathSet};
use rspack_util::fx_hash::FxHashSet;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::{
  EventBatch, FsEventKind, FsWatcher, ResolvedEvents, TimeInfoEntries,
  paths::PathManager,
  scanner::Scanner,
  trigger::Trigger,
  watch_event_source::{WatchBackendMode, WatchEventSource, handle_event},
};

/// Recorded under the aggregate-set lock to preserve acceptance and snapshot order.
#[derive(Debug)]
pub enum ExecutorEvent {
  Accepted {
    at: Instant,
    events: Vec<(String, FsEventKind)>,
  },
  Aggregated {
    at: Instant,
    changed_files: FxHashSet<String>,
    deleted_files: FxHashSet<String>,
  },
}

pub(crate) type ExecutorTrace = Arc<Mutex<Vec<ExecutorEvent>>>;

/// Read after closing the watcher to inspect its complete executor timeline.
pub fn take_executor_events(watcher: &FsWatcher) -> Vec<ExecutorEvent> {
  std::mem::take(
    &mut *watcher
      .executor_trace
      .lock()
      .expect("executor trace poisoned"),
  )
}

/// Capture the explicit dependencies now and finish collecting their context members later.
pub fn begin_time_info_snapshot(
  watcher: &FsWatcher,
) -> impl FnOnce() -> (TimeInfoEntries, TimeInfoEntries) + '_ {
  let registered = watcher.path_manager.collect_registered_time_info();
  move || watcher.path_manager.collect_context_time_info(registered)
}

pub struct DirectoryAnalyzer {
  paths: Arc<PathManager>,
  trigger: Arc<Trigger>,
  source: Arc<WatchEventSource>,
  scan_tx: UnboundedSender<EventBatch>,
  events: UnboundedReceiver<ResolvedEvents>,
}

impl Default for DirectoryAnalyzer {
  fn default() -> Self {
    let paths = Arc::new(PathManager::default().with_follow_symlinks(true));
    let (tx, events) = unbounded_channel();
    let trigger = Arc::new(Trigger::new(Arc::clone(&paths), tx));
    let source = WatchEventSource::new_planning(Arc::clone(&trigger));
    paths.attach_source(Arc::downgrade(&source));
    let scan_tx = trigger.backfill_sender();
    Self {
      paths,
      trigger,
      source,
      scan_tx,
      events,
    }
  }
}

impl DirectoryAnalyzer {
  pub fn with_mock() -> (Self, Arc<MockBackend>) {
    Self::with_mode_and_mock(WatchBackendMode::NonRecursivePerDir)
  }

  pub fn with_recursive_mock() -> (Self, Arc<MockBackend>) {
    Self::with_mode_and_mock(WatchBackendMode::RecursiveRoots)
  }

  pub fn with_ignored_and_mock(ignored: crate::FsWatcherIgnored) -> (Self, Arc<MockBackend>) {
    let paths = Arc::new(PathManager::new(ignored).with_follow_symlinks(true));
    let (tx, events) = unbounded_channel();
    let trigger = Arc::new(Trigger::new(Arc::clone(&paths), tx));
    let mock = Arc::new(MockBackend::default());
    let source = WatchEventSource::new_with_mock(
      WatchBackendMode::NonRecursivePerDir,
      Arc::clone(&trigger),
      Arc::clone(&mock),
    );
    paths.attach_source(Arc::downgrade(&source));
    let scan_tx = trigger.backfill_sender();
    (
      Self {
        paths,
        trigger,
        source,
        scan_tx,
        events,
      },
      mock,
    )
  }

  fn with_mode_and_mock(mode: WatchBackendMode) -> (Self, Arc<MockBackend>) {
    let paths = Arc::new(PathManager::default().with_follow_symlinks(true));
    let (tx, events) = unbounded_channel();
    let trigger = Arc::new(Trigger::new(Arc::clone(&paths), tx));
    let mock = Arc::new(MockBackend::default());
    let source = WatchEventSource::new_with_mock(mode, Arc::clone(&trigger), Arc::clone(&mock));
    paths.attach_source(Arc::downgrade(&source));
    let scan_tx = trigger.backfill_sender();
    (
      Self {
        paths,
        trigger,
        source,
        scan_tx,
        events,
      },
      mock,
    )
  }

  pub async fn update(
    &self,
    files: (Vec<InternedPath>, Vec<InternedPath>),
    contexts: (Vec<InternedPath>, Vec<InternedPath>),
    missing: (Vec<InternedPath>, Vec<InternedPath>),
  ) -> rspack_error::Result<()> {
    self.paths.reset();
    self
      .paths
      .update(
        (files.0.into_iter(), files.1.into_iter()),
        (contexts.0.into_iter(), contexts.1.into_iter()),
        (missing.0.into_iter(), missing.1.into_iter()),
      )
      .await
  }

  pub fn sync(&self) -> rspack_error::Result<()> {
    self.source.sync(self.paths.access())
  }

  pub fn active_patterns(&self) -> Vec<(InternedPath, RecursiveMode)> {
    self.source.active_patterns()
  }

  pub fn physical_watch_count(&self) -> usize {
    self.source.physical_watch_count()
  }

  pub async fn scan_contexts(&self, start_time: SystemTime) -> Vec<InternedPath> {
    self.paths.scan_contexts(start_time).await
  }

  pub fn analyze(&self) -> Vec<(InternedPath, RecursiveMode)> {
    let _ = self.source.sync(self.paths.access());
    self.source.active_patterns()
  }

  pub fn watch_context_subdirs(&self, dirs: &[InternedPath]) -> rspack_error::Result<()> {
    self.source.watch_context_subdirs(dirs)
  }

  pub fn unwatch_context_subdirs(&self, dirs: &[InternedPath]) {
    self.source.unwatch_context_subdirs(dirs);
  }

  pub fn reconcile_context_subdirs(&self, desired: &InternedPathSet) -> rspack_error::Result<()> {
    self.source.reconcile_context_subdirs(desired)
  }

  pub fn invalidate_path(&self, path: &InternedPath) {
    self.source.invalidate_path(path);
  }

  pub fn on_native_event(&self, event: Event) {
    handle_event(event, &self.trigger, &self.source);
  }

  pub fn on_scanned_change(&self, path: &InternedPath) {
    self.trigger.on_scanned_change(path);
  }

  pub fn scan(&self, start_time: SystemTime) {
    Scanner::new(self.scan_tx.clone(), Arc::clone(&self.paths)).scan(start_time);
  }

  pub async fn next_events(&mut self) -> Vec<(InternedPath, FsEventKind)> {
    self
      .events
      .recv()
      .await
      .expect("event processor should remain active")
      .dependencies
      .into_iter()
      .map(|event| (event.path, event.kind))
      .collect()
  }
}

pub use crate::{
  directory_watcher::{DirectoryWatcher, WatcherSubKind},
  watch_event_source::{MockBackend, WatchOp},
  watcher_manager::{ContextLookup, WatcherManager, normalize_dir_path},
};
pub fn watcher_counts(watcher: &FsWatcher) -> (usize, (usize, usize)) {
  let directory_watchers = watcher.path_manager.watchers.directories.len();
  (directory_watchers, watcher.path_manager.index_sizes())
}

pub fn context_index_len(watcher: &FsWatcher) -> usize {
  watcher.path_manager.context_index_len()
}

pub fn directory_watcher_has_no_files(watcher: &FsWatcher, dir: &InternedPath) -> bool {
  watcher
    .path_manager
    .watchers
    .get(dir)
    .is_some_and(|directory_watcher| directory_watcher.files.is_empty())
}
