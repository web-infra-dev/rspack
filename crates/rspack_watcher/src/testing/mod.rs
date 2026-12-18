//! Internal test support for the watcher.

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
pub use crate::{link_resolver::LinkResolver, paths::normalize_dir_path};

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
  let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
  let draft = if watcher
    .engine_tx
    .send(crate::graph::messages::EngineMsg::CollectTimeInfo { reply: reply_tx })
    .is_ok()
  {
    reply_rx.recv().ok()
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
  let (tx, rx) = std::sync::mpsc::sync_channel(1);
  watcher
    .engine_tx
    .send(crate::graph::messages::EngineMsg::Inspect(Box::new(
      move |engine| {
        let _ = tx.send(f(engine));
      },
    )))
    .ok()?;
  rx.recv().ok()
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
  assert!(dw.set_directory(
    &subdir_slash,
    earlier,
    Some(earlier),
    None,
    true,
    &mut events,
    &mut effects
  ));
  assert!(!dw.set_directory(
    &InternedPath::from("/r"),
    earlier,
    None,
    None,
    true,
    &mut events,
    &mut effects
  ));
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

pub fn reduce_plan_paths(
  paths: Vec<InternedPath>,
  limit: usize,
  mut is_symlink: impl FnMut(&InternedPath) -> bool,
) -> Vec<(InternedPath, bool, Vec<InternedPath>)> {
  let input = paths
    .into_iter()
    .enumerate()
    .map(|(idx, p)| (p, vec![idx]))
    .collect();
  crate::event_source::reduce_plan::reduce_plan(input, limit, |p| is_symlink(p))
    .into_iter()
    .map(|planned| {
      let mut covered: Vec<InternedPath> = planned.items.into_iter().map(|(_, p)| p).collect();
      covered.sort_by(|a, b| a.as_str().cmp(b.as_str()));
      covered.dedup();
      (planned.root, planned.recursive, covered)
    })
    .collect()
}

#[derive(Clone, Copy)]
pub struct ProbeWatchHandle {
  dir_id: crate::graph::DirId,
  watch_id: crate::graph::OsWatchId,
}

pub struct NativeReducePlanProbe {
  source: crate::event_source::native::NativeEventSource,
  dirs: slotmap::SlotMap<crate::graph::DirId, ()>,
  rx: tokio::sync::mpsc::UnboundedReceiver<crate::event_source::OsEvent>,
}

impl NativeReducePlanProbe {
  pub fn new(limit: usize) -> Self {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let sink = std::sync::Arc::new(move |ev: crate::event_source::OsEvent| {
      let _ = tx.send(ev);
    });
    Self {
      source: crate::event_source::native::NativeEventSource::with_watch_limit(sink, Some(limit)),
      dirs: slotmap::SlotMap::with_key(),
      rx,
    }
  }

  pub fn acquire(&mut self, dir_path: &InternedPath) -> ProbeWatchHandle {
    use crate::event_source::WatchEventSource;
    let dir_id = self.dirs.insert(());
    let watch_id = self.source.acquire(dir_id, dir_path.clone());
    ProbeWatchHandle { dir_id, watch_id }
  }

  pub fn release(&mut self, handle: ProbeWatchHandle) {
    use crate::event_source::WatchEventSource;
    self.source.release(handle.watch_id);
    self.dirs.remove(handle.dir_id);
  }

  pub fn flush_plan(&mut self) -> rspack_error::Result<()> {
    use crate::event_source::WatchEventSource;
    self
      .source
      .flush_plan()
      .map_err(|mut errs| errs.remove(0).1)
  }

  pub fn watched_paths(&self) -> Vec<InternedPath> {
    use crate::event_source::WatchEventSource;
    self.source.watched_paths()
  }

  pub fn is_covered_by_recursive(&self, handle: ProbeWatchHandle) -> bool {
    use crate::event_source::WatchEventSource;
    self.source.is_covered_by_recursive(handle.watch_id)
  }

  pub async fn recv_entry_for_dir(
    &mut self,
    handle: ProbeWatchHandle,
    timeout: std::time::Duration,
  ) -> Option<(Option<String>, crate::FsEventKind)> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
      let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
      if remaining.is_zero() {
        return None;
      }
      let ev = tokio::time::timeout(remaining, self.rx.recv())
        .await
        .ok()??;
      if let crate::event_source::OsEvent::Entry {
        dir_id,
        filename,
        kind,
        ..
      } = ev
        && dir_id == handle.dir_id
      {
        return Some((filename, kind));
      }
    }
  }

  pub fn close(&mut self) {
    use crate::event_source::WatchEventSource;
    self.source.close();
  }
}
