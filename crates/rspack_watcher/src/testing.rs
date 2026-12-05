//! Internal test support for the watcher.

use std::{
  sync::{Arc, Mutex},
  time::{Instant, SystemTime},
};

use notify::{Event, RecursiveMode};
use rspack_paths::InternedPath;
use rspack_util::fx_hash::FxHashSet;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::{
  EventBatch, FsEventKind, FsWatcher, FsWatcherIgnored, ResolvedEvents, TimeInfoEntries,
  analyzer::Analyzer, disk_watcher::handle_event, paths::PathManager, scanner::Scanner,
  trigger::Trigger,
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
  scan_tx: UnboundedSender<EventBatch>,
  events: UnboundedReceiver<ResolvedEvents>,
}

impl Default for DirectoryAnalyzer {
  fn default() -> Self {
    Self::new(FsWatcherIgnored::default(), true)
  }
}

impl DirectoryAnalyzer {
  pub fn new(ignored: FsWatcherIgnored, follow_symlinks: bool) -> Self {
    let paths = Arc::new(PathManager::new(ignored).with_follow_symlinks(follow_symlinks));
    let (tx, events) = unbounded_channel();
    let trigger = Arc::new(Trigger::new(Arc::clone(&paths), tx));
    let scan_tx = trigger.backfill_sender();
    Self {
      paths,
      trigger,
      scan_tx,
      events,
    }
  }

  pub fn watcher_counts(&self) -> (usize, (usize, usize)) {
    path_manager_counts(&self.paths)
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

  pub async fn register_and_scan_context(
    &self,
    context: InternedPath,
    start_time: SystemTime,
  ) -> rspack_error::Result<Vec<InternedPath>> {
    self.paths.reset();
    self
      .paths
      .update_with_start_time(
        Default::default(),
        (vec![context], vec![]),
        Default::default(),
        start_time,
      )
      .await?;
    Ok(self.paths.scan_contexts(start_time).await)
  }

  pub fn collect_time_info_entries(&self) -> (TimeInfoEntries, TimeInfoEntries) {
    self.paths.collect_time_info_entries()
  }

  pub fn analyze(&self) -> Vec<(InternedPath, RecursiveMode)> {
    self
      .trigger
      .analyzer
      .analyze(self.paths.access())
      .into_iter()
      .map(|pattern| (pattern.path, pattern.mode))
      .collect()
  }

  pub fn invalidate_path(&self, path: &InternedPath) {
    self.trigger.analyzer.invalidate_path(path);
  }

  pub fn on_native_event(&self, event: Event) {
    handle_event(event, &self.trigger);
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
  watcher_manager::{ContextLookup, WatcherManager, normalize_dir_path},
};
pub fn watcher_counts(watcher: &FsWatcher) -> (usize, (usize, usize)) {
  path_manager_counts(&watcher.path_manager)
}

fn path_manager_counts(paths: &PathManager) -> (usize, (usize, usize)) {
  (paths.watchers.directories.len(), paths.index_sizes())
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
