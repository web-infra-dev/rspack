//! Internal test support for the graph watcher engine.

mod analyzer;
mod analyzer_helpers;
mod scan_harness;

use std::{
  sync::{Arc, Mutex},
  time::Instant,
};

pub use analyzer::DirectoryAnalyzer;
use rspack_paths::InternedPath;
use rspack_util::fx_hash::FxHashSet;
pub use scan_harness::ScanHarness;

use crate::{FsEventKind, FsWatcher};
pub use crate::{
  directory_watcher::{DirectoryWatcher, WatcherSubKind},
  link_resolver::LinkResolver,
  paths::normalize_dir_path,
  watcher_manager::{ContextLookup, WatcherManager},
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
) -> impl FnOnce() -> (crate::TimeInfoEntries, crate::TimeInfoEntries) + '_ {
  let (reply_tx, reply_rx) = crate::graph::messages::sync_reply();
  let draft = if watcher
    .engine_tx
    .send(crate::graph::messages::EngineMsg::CollectTimeInfo { reply: reply_tx })
    .is_ok()
  {
    reply_rx.recv()
  } else {
    None
  };
  move || match draft {
    Some(draft) => draft.finalize(),
    None => (Vec::new(), Vec::new()),
  }
}

pub struct AnalyzedEvents {
  pub dependencies: Vec<(InternedPath, FsEventKind)>,
  pub raw: Vec<(InternedPath, FsEventKind)>,
  pub context_removal: Option<InternedPath>,
}

pub struct ScanDelta {
  pub added_files: Vec<InternedPath>,
  pub added_directories: Vec<InternedPath>,
  pub added_missing: Vec<InternedPath>,
  pub dirs_to_scan: Vec<InternedPath>,
  pub attach_events: Vec<(InternedPath, FsEventKind)>,
}

pub struct DirectoryScanState {
  pub nested_watching: bool,
  pub has_explicit_directory_sub: bool,
  pub parent_context: Option<InternedPath>,
  pub scanning: bool,
  pub scan_again: bool,
  pub initial_scan: bool,
  pub scan_id: u64,
  pub directories: Vec<InternedPath>,
  pub files: Vec<InternedPath>,
}

#[derive(Clone, Default)]
pub struct WatchOrderRecorder {
  watched: Arc<Mutex<Vec<InternedPath>>>,
}

impl WatchOrderRecorder {
  pub fn watched_dirs(&self) -> Vec<InternedPath> {
    self
      .watched
      .lock()
      .expect("watch recorder poisoned")
      .clone()
  }

  pub(crate) fn log_handle(&self) -> Arc<Mutex<Vec<InternedPath>>> {
    Arc::clone(&self.watched)
  }
}

fn inspect_engine<R: Send + 'static>(
  watcher: &FsWatcher,
  f: impl FnOnce(&crate::graph::WatcherEngine) -> R + Send + 'static,
) -> Option<R> {
  let (tx, rx) = crate::graph::messages::sync_reply();
  watcher
    .engine_tx
    .send(crate::graph::messages::EngineMsg::Inspect(Box::new(
      move |engine| {
        tx.send(f(engine));
      },
    )))
    .ok()?;
  rx.recv()
}

pub fn watcher_counts(watcher: &FsWatcher) -> (usize, (usize, usize)) {
  inspect_engine(watcher, |engine| {
    let dir_count = engine.dirs.len();
    let files_sum = engine.dirs.values().map(|dw| dw.files.len()).sum();
    let logical_len =
      engine.logical_files.len() + engine.logical_dirs.len() + engine.logical_missing.len();
    (dir_count, (files_sum, logical_len))
  })
  .unwrap_or((0, (0, 0)))
}

pub fn context_index_len(watcher: &FsWatcher) -> usize {
  inspect_engine(watcher, |engine| {
    engine
      .dirs
      .values()
      .map(|dw| dw.files.len() + dw.directories.len())
      .sum()
  })
  .unwrap_or(0)
}

pub fn directory_watcher_has_no_files(watcher: &FsWatcher, dir: &InternedPath) -> bool {
  let norm = normalize_dir_path(dir);
  inspect_engine(watcher, move |engine| {
    engine
      .dir_by_path
      .get(&norm)
      .and_then(|id| engine.dirs.get(*id))
      .is_some_and(|dw| dw.files.is_empty())
  })
  .unwrap_or(false)
}
