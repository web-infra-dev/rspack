//! Internal test support for the graph watcher engine.

mod analyzer;
mod analyzer_helpers;
mod executor;
mod reduce_plan;
mod reduce_plan_probe;
mod scan_harness;

use std::{
  sync::{Arc, Mutex},
  time::Instant,
};

pub use analyzer::DirectoryAnalyzer;
pub use executor::pending_executor_snapshots;
pub use reduce_plan::{
  MacosFlushHarness, MacosOpFailure, WatchPlanTraceOp, WindowsPlanHarness,
  is_notify_permission_denied_path_gone, plan_macos_common_root_paths, reduce_plan_paths,
  run_apply_watch_plan_trace, run_apply_watch_plan_trace_with_reinstall,
};
pub use reduce_plan_probe::{NativeReducePlanProbe, ProbeWatchHandle};
use rspack_paths::InternedPath;
use rspack_util::fx_hash::FxHashSet;
pub use scan_harness::ScanHarness;

use crate::{FsEventKind, FsWatcher};
pub use crate::{link_resolver::LinkResolver, paths::normalize_dir_path};

pub const TEST_FS_ACCURACY_MS: u64 = 10;

/// Pin the process-wide filesystem accuracy so parallel non-accuracy tests
/// observe a deterministic accuracy floor instead of racing while narrowing.
pub fn pin_fs_accuracy_for_test(accuracy: u64) {
  crate::time::set_fs_accuracy_for_test(accuracy);
}

/// Pin process-wide filesystem accuracy to [`TEST_FS_ACCURACY_MS`] (`10ms`)
/// in non-accuracy test binaries.
pub fn setup_test_fs_accuracy() {
  pin_fs_accuracy_for_test(TEST_FS_ACCURACY_MS);
}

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

pub fn symlink_scope_count(watcher: &FsWatcher) -> usize {
  inspect_engine(watcher, |engine| engine.scopes.len()).unwrap_or(0)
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

pub fn verify_dir_node_removed_times_cap() {
  use std::time::{Duration, SystemTime};
  let now = SystemTime::now();
  let earlier = now - Duration::from_secs(3600);
  let now_ms = rspack_util::time::current_time();
  let mut dirs: slotmap::SlotMap<crate::graph::DirId, crate::graph::DirNode> =
    slotmap::SlotMap::with_key();
  let id = dirs.insert_with_key(|id| crate::graph::DirNode::new(id, "/r".into(), true, false));
  let dw = &mut dirs[id];
  let (child_file, subdir_slash, subdir_norm) = (
    InternedPath::from("/r/c"),
    InternedPath::from("/r/d/"),
    InternedPath::from("/r/d"),
  );
  let mut events = Vec::new();
  let mut effects = Vec::new();
  let update = |initial, ignore_when_equal| crate::graph::dir_snapshot::FileTimeUpdate {
    initial,
    ignore_when_equal,
    check_aged_same_mtime: false,
    appeared: false,
    is_symlink: false,
    now: now_ms,
  };
  assert!(dw.set_file_time(
    &child_file,
    earlier,
    update(true, false),
    &mut events,
    &mut effects
  ));
  assert!(!dw.set_file_time(
    &child_file,
    earlier,
    update(false, true),
    &mut events,
    &mut effects
  ));
  assert_eq!(
    dw.sync_subdirectory(
      &subdir_slash,
      earlier,
      Some(earlier),
      None,
      true,
      &mut events,
      &mut effects
    ),
    crate::graph::dir_snapshot::SubdirSync::Appeared
  );
  assert_eq!(
    dw.sync_subdirectory(
      &InternedPath::from("/r"),
      earlier,
      None,
      None,
      true,
      &mut events,
      &mut effects
    ),
    crate::graph::dir_snapshot::SubdirSync::Skipped
  );
  assert!(dw.set_missing(&child_file, false, &mut events, &mut effects));
  assert!(dw.removed_times.contains_key(&child_file));
  assert!(dw.set_file_time(
    &child_file,
    now,
    update(false, false),
    &mut events,
    &mut effects
  ));
  assert!(!dw.removed_times.contains_key(&child_file));
  assert!(dw.directory_safe_times.contains_key(&subdir_norm));
  dw.on_directory_removed(true, &mut events, &mut effects);
  assert!(!dw.exists);

  dw.removed_times.clear();
  dw.removed_times.insert(InternedPath::from("/r/old"), 0);
  for index in 0..1025 {
    let path = InternedPath::from(format!("/r/f{index}"));
    assert!(dw.set_file_time(&path, now, update(false, false), &mut events, &mut effects));
    assert!(dw.set_missing(&path, false, &mut events, &mut effects));
    if index == 1023 {
      assert_eq!(dw.removed_times.len(), 1024);
    }
  }
  assert_eq!(dw.removed_times.len(), 1);
  assert!(!dw.removed_times.contains_key(&InternedPath::from("/r/old")));
}

struct FailingInitEventSource {
  init_error: Option<String>,
}

impl crate::event_source::WatchEventSource for FailingInitEventSource {
  fn acquire(
    &mut self,
    _dir_id: crate::graph::DirId,
    _dir_path: InternedPath,
  ) -> crate::graph::OsWatchId {
    crate::graph::OsWatchId::default()
  }

  fn release(&mut self, _id: crate::graph::OsWatchId) {}

  fn is_covered_by_recursive(&self, _id: crate::graph::OsWatchId) -> bool {
    false
  }

  fn fatal_error(&self) -> Option<rspack_error::Error> {
    self
      .init_error
      .as_deref()
      .map(|msg| rspack_error::error!("{msg}"))
  }

  fn flush_plan(&mut self) -> Result<(), Vec<crate::event_source::WatchPlanError>> {
    match &self.init_error {
      Some(msg) => Err(vec![crate::event_source::WatchPlanError::Global(
        rspack_error::error!("{msg}"),
      )]),
      None => Ok(()),
    }
  }

  fn close(&mut self) {
    self.init_error = None;
  }

  fn watched_paths(&self) -> Vec<InternedPath> {
    Vec::new()
  }
}

/// Builds an [`FsWatcher`] whose backend reports an initialization failure
/// through the normal watch error callback instead of panicking.
pub fn new_watcher_with_init_error(message: impl Into<String>) -> FsWatcher {
  FsWatcher::new_with_event_source(
    crate::FsWatcherOptions::default(),
    crate::FsWatcherIgnored::None,
    Box::new(FailingInitEventSource {
      init_error: Some(message.into()),
    }),
  )
}
