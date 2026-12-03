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
  EventBatch, FsEventKind, FsWatcher, ResolvedEvents, TimeInfoEntries, analyzer::Analyzer,
  disk_watcher::handle_event, paths::PathManager, scanner::Scanner, trigger::Trigger,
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
    let paths = Arc::new(PathManager::default().with_follow_symlinks(true));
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
}

impl DirectoryAnalyzer {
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

pub struct ScanDelta {
  pub added_files: Vec<InternedPath>,
  pub added_directories: Vec<InternedPath>,
  pub added_missing: Vec<InternedPath>,
}

pub struct DirectoryScanState {
  pub nested_watching: bool,
  pub has_explicit_directory_sub: bool,
  pub parent_context: Option<InternedPath>,
  pub scanning: bool,
  pub scan_again: bool,
  pub initial_scan: bool,
  pub scan_generation: u64,
  pub directories: Vec<InternedPath>,
  pub context_files: Vec<InternedPath>,
}

#[derive(Default)]
pub struct WatchOrderRecorder {
  watched: Mutex<Vec<InternedPath>>,
}

impl WatchOrderRecorder {
  pub fn watched_dirs(&self) -> Vec<InternedPath> {
    self
      .watched
      .lock()
      .expect("watch recorder poisoned")
      .clone()
  }
}

impl crate::scan::DirWatchHook for WatchOrderRecorder {
  fn watch_dirs(&self, dirs: &[InternedPath]) {
    self
      .watched
      .lock()
      .expect("watch recorder poisoned")
      .extend(dirs.iter().cloned());
  }
}

pub struct ScanHarness {
  state: crate::subscriptions::SubscriptionState,
}

impl ScanHarness {
  pub fn new(ignored: crate::FsWatcherIgnored, follow_symlinks: bool) -> Self {
    let matcher = Arc::new(crate::ignored::IgnoredMatcher::new(ignored));
    let manager = Arc::new(WatcherManager::new(matcher, follow_symlinks));
    Self {
      state: crate::subscriptions::SubscriptionState::new(manager),
    }
  }

  pub async fn update(
    &self,
    files: (Vec<InternedPath>, Vec<InternedPath>),
    directories: (Vec<InternedPath>, Vec<InternedPath>),
    missing: (Vec<InternedPath>, Vec<InternedPath>),
    start_time: SystemTime,
  ) -> rspack_error::Result<ScanDelta> {
    let delta = self
      .state
      .update_with_start_time(files, directories, missing, start_time, false)
      .await?;
    Ok(ScanDelta {
      added_files: delta.added_files,
      added_directories: delta.added_directories,
      added_missing: delta.added_missing,
    })
  }

  pub async fn scan_directory(
    &self,
    dir: &InternedPath,
    initial: bool,
    observed: bool,
    changed_since: Option<u64>,
  ) -> (Vec<(InternedPath, FsEventKind)>, Vec<InternedPath>) {
    let out = crate::scan::scan_directory(
      &self.state.manager,
      dir,
      initial,
      observed,
      changed_since,
      &[],
    )
    .await;
    let events = out
      .events
      .into_iter()
      .map(|event| (event.path, event.kind))
      .collect();
    let child_dirs = out.child_dirs.into_iter().map(|(child, _)| child).collect();
    (events, child_dirs)
  }

  pub async fn scan_directory_tree(
    &self,
    roots: Vec<InternedPath>,
    initial: bool,
    observed: bool,
    changed_since: Option<u64>,
    watch_recorder: Option<&WatchOrderRecorder>,
  ) -> Vec<(InternedPath, FsEventKind)> {
    let hook = watch_recorder.map(|rec| rec as &dyn crate::scan::DirWatchHook);
    crate::scan::scan_directory_tree(
      &self.state.manager,
      roots,
      initial,
      observed,
      changed_since,
      hook,
    )
    .await
    .into_iter()
    .map(|event| (event.path, event.kind))
    .collect()
  }

  pub async fn scan_added_targets(
    &self,
    added_files: Vec<InternedPath>,
    added_missing: Vec<InternedPath>,
    start_time: SystemTime,
  ) -> Vec<(InternedPath, FsEventKind)> {
    crate::scan::scan_added_targets(&self.state.manager, added_files, added_missing, start_time)
      .await
      .into_iter()
      .map(|event| (event.path, event.kind))
      .collect()
  }

  pub fn collect_time_info_entries(&self) -> (TimeInfoEntries, TimeInfoEntries) {
    self.state.collect_time_info_entries()
  }

  pub fn reset(&self) {
    self.state.reset();
  }

  pub fn record_discovered_directory(
    &self,
    dir: &InternedPath,
    birthtime: SystemTime,
    mtime: Option<SystemTime>,
    initial: bool,
  ) -> bool {
    self
      .state
      .manager
      .record_discovered_directory(dir, birthtime, mtime, initial)
  }

  pub fn directory_state(&self, dir: &InternedPath) -> Option<DirectoryScanState> {
    self.state.manager.get(dir).map(|dw| DirectoryScanState {
      nested_watching: dw.nested_watching,
      has_explicit_directory_sub: dw.has_explicit_directory_sub(),
      parent_context: dw.parent_context.clone(),
      scanning: dw.scanning,
      scan_again: dw.scan_again,
      initial_scan: dw.initial_scan,
      scan_generation: dw.scan_generation,
      directories: dw.directories.iter().cloned().collect(),
      context_files: dw.context_files.iter().cloned().collect(),
    })
  }
}
