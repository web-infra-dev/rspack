//! Internal test support for the watcher.

use std::{
  path::Path,
  sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
  },
  time::{Instant, SystemTime},
};

use notify::{Event, RecursiveMode};
use rspack_paths::InternedPath;
use rspack_util::{fx_hash::FxHashSet, time::system_time_to_millis};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use crate::{
  FsEventKind, FsWatcher, ResolvedEvents, TimeInfoEntries, analyzer::Analyzer,
  disk_watcher::handle_event, scan, subscriptions::WatchpackState, trigger::Trigger,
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
  move || watcher.state.collect_time_info_entries()
}

pub struct DirectoryAnalyzer {
  state: Arc<WatchpackState>,
  trigger: Arc<Trigger>,
  events: UnboundedReceiver<ResolvedEvents>,
}

impl Default for DirectoryAnalyzer {
  fn default() -> Self {
    let manager = Arc::new(WatcherManager::default().with_follow_symlinks(true));
    let state = Arc::new(WatchpackState::new(Arc::clone(&manager)));
    let (tx, events) = unbounded_channel();
    let trigger = Arc::new(Trigger::new(manager, tx, None));
    Self {
      state,
      trigger,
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
    self.state.reset();
    self
      .state
      .update_with_start_time(files, contexts, missing, SystemTime::now(), false)
      .await?;
    Ok(())
  }

  pub fn analyze(&self) -> Vec<(InternedPath, RecursiveMode)> {
    self
      .trigger
      .analyzer
      .analyze(self.state.view())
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
    self.trigger.on_scanned_event(path, FsEventKind::Change);
  }

  pub fn scan(&self, start_time: SystemTime) {
    let view = self.state.view();
    let added_files: Vec<_> = view.files().1.iter().map(|p| p.clone()).collect();
    let added_dirs: Vec<_> = view.directories().1.iter().map(|p| p.clone()).collect();
    let added_missing: Vec<_> = view.missing().1.iter().map(|p| p.clone()).collect();
    let manager = Arc::clone(&self.state.manager);
    let trigger = Arc::clone(&self.trigger);
    let start_ms = system_time_to_millis(start_time);

    tokio::spawn(async move {
      let mut scanned = Vec::new();
      if !added_files.is_empty() || !added_missing.is_empty() {
        scanned
          .extend(scan::scan_added_targets(&manager, added_files, added_missing, start_time).await);
      }
      if !added_dirs.is_empty() {
        scanned.extend(
          scan::scan_directory_tree(
            &manager,
            added_dirs,
            true,
            false,
            Some(start_ms),
            scan::WatchDirsTarget::None,
          )
          .await,
        );
      }
      for ev in scanned {
        trigger.on_scanned_event(&ev.path, ev.kind);
      }
    });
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
  disk_watcher::DiskWatchMetrics,
  watcher_manager::{ContextLookup, WatcherManager, normalize_dir_path},
};

pub fn disk_watch_metrics(watcher: &FsWatcher) -> DiskWatchMetrics {
  watcher.disk_watch_counters.snapshot()
}

pub fn watcher_counts(watcher: &FsWatcher) -> (usize, (usize, usize)) {
  let directory_watchers = watcher.state.manager.directories.len();
  (directory_watchers, watcher.state.index_sizes())
}

pub fn context_index_len(watcher: &FsWatcher) -> usize {
  watcher.state.context_index_len()
}

pub fn directory_watcher_has_no_files(watcher: &FsWatcher, dir: &InternedPath) -> bool {
  watcher
    .state
    .manager
    .get(dir)
    .is_some_and(|directory_watcher| directory_watcher.files.is_empty())
}

pub struct TargetScanGate {
  entered: AtomicBool,
  released: AtomicBool,
  finished: AtomicBool,
  entered_notify: tokio::sync::Notify,
  released_notify: tokio::sync::Notify,
  finished_notify: tokio::sync::Notify,
}

impl Default for TargetScanGate {
  fn default() -> Self {
    Self::new()
  }
}

impl TargetScanGate {
  pub fn new() -> Self {
    Self {
      entered: AtomicBool::new(false),
      released: AtomicBool::new(false),
      finished: AtomicBool::new(false),
      entered_notify: tokio::sync::Notify::new(),
      released_notify: tokio::sync::Notify::new(),
      finished_notify: tokio::sync::Notify::new(),
    }
  }

  pub(crate) async fn notify_entered_and_wait(&self) {
    self.entered.store(true, Ordering::SeqCst);
    self.entered_notify.notify_waiters();
    wait_flag(&self.released, &self.released_notify).await;
  }

  pub async fn wait_entered(&self) {
    wait_flag(&self.entered, &self.entered_notify).await;
  }

  pub fn release(&self) {
    self.released.store(true, Ordering::SeqCst);
    self.released_notify.notify_waiters();
  }

  pub(crate) fn mark_finished(&self) {
    self.finished.store(true, Ordering::SeqCst);
    self.finished_notify.notify_waiters();
  }

  pub async fn wait_finished(&self) {
    wait_flag(&self.finished, &self.finished_notify).await;
  }
}

async fn wait_flag(flag: &AtomicBool, notify: &tokio::sync::Notify) {
  loop {
    let notified = notify.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();
    if flag.load(Ordering::SeqCst) {
      return;
    }
    notified.await;
  }
}

pub fn arm_target_scan_gate(watcher: &FsWatcher, dir: &Path) -> Arc<TargetScanGate> {
  let gate = Arc::new(TargetScanGate::new());
  watcher
    .state
    .manager
    .arm_target_scan_gate(&InternedPath::from(dir), Arc::clone(&gate));
  gate
}
