use std::sync::Mutex;

use cow_utils::CowUtils;
use notify::{
  ErrorKind, Event, EventKind, PathOp, RecursiveMode,
  event::{ModifyKind, RemoveKind, RenameMode},
};
use rspack_paths::{InternedPath, InternedPathMap};
use slotmap::SlotMap;
use smallvec::SmallVec;

use crate::{
  event_source::{
    OsEvent,
    common::{NativeWatchEntry, RouterState, route_notify_event},
    macos::{BatchOutcome, MacosBatchError, MacosBatchOps, execute_macos_batch, flush_macos_plan},
    macos_plan::plan_macos_watches,
    watch_plan::{WatchPlanOps, apply_watch_plan},
    windows::plan_windows_watches,
  },
  graph::{DirId, OsWatchId},
  paths::{normalize_dir_path, os_dir_path},
};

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchPlanTraceOp {
  Watch { path: InternedPath, recursive: bool },
  Unwatch { path: InternedPath },
}

#[derive(Debug)]
pub struct WatchPlanTraceResult {
  pub ops: Vec<WatchPlanTraceOp>,
  pub active: Vec<(InternedPath, bool)>,
  pub errors: Vec<(InternedPath, bool)>,
  pub retained_fallback: bool,
}

/// Runs `watch_plan::apply_watch_plan` against a deterministic recording backend
/// to verify transition ordering and fallback retention without OS races.
pub fn run_apply_watch_plan_trace(
  initial_active: Vec<(InternedPath, bool)>,
  watched_dirs: Vec<InternedPath>,
  desired_plan: Vec<(InternedPath, bool, Vec<InternedPath>)>,
  fail_watch: impl FnMut(&InternedPath, bool) -> Option<bool>,
) -> WatchPlanTraceResult {
  let mut dirs: SlotMap<DirId, ()> = SlotMap::with_key();
  let mut watches: SlotMap<OsWatchId, NativeWatchEntry> = SlotMap::with_key();
  let mut by_path: InternedPathMap<OsWatchId> = InternedPathMap::default();
  for path in watched_dirs {
    let norm = normalize_dir_path(&path);
    let dir_id = dirs.insert(());
    let watch_id = watches.insert(NativeWatchEntry {
      dir_id,
      logical_path: norm.clone(),
      canonical_path: norm.clone(),
      watch_path: norm.clone(),
      parent_watches: SmallVec::new(),
      active: true,
    });
    by_path.insert(norm, watch_id);
  }

  let mut active_os_watches: InternedPathMap<RecursiveMode> = initial_active
    .into_iter()
    .map(|(p, rec)| {
      (
        normalize_dir_path(&p),
        if rec {
          RecursiveMode::Recursive
        } else {
          RecursiveMode::NonRecursive
        },
      )
    })
    .collect();

  let mut desired: InternedPathMap<(RecursiveMode, Vec<OsWatchId>)> = InternedPathMap::default();
  for (root, rec, members) in desired_plan {
    let mode = if rec {
      RecursiveMode::Recursive
    } else {
      RecursiveMode::NonRecursive
    };
    let member_ids = members
      .into_iter()
      .filter_map(|m| by_path.get(&normalize_dir_path(&m)).copied())
      .collect();
    desired.insert(normalize_dir_path(&root), (mode, member_ids));
  }

  struct TraceOps<F> {
    ops: Vec<WatchPlanTraceOp>,
    fail_watch: F,
  }
  impl<F: FnMut(&InternedPath, bool) -> Option<bool>> WatchPlanOps for TraceOps<F> {
    type Error = bool;

    fn watch(&mut self, path: &InternedPath, mode: RecursiveMode) -> Result<(), bool> {
      let recursive = mode == RecursiveMode::Recursive;
      self.ops.push(WatchPlanTraceOp::Watch {
        path: path.clone(),
        recursive,
      });
      if let Some(gone) = (self.fail_watch)(path, recursive) {
        Err(gone)
      } else {
        Ok(())
      }
    }

    fn unwatch(&mut self, path: &InternedPath) {
      self
        .ops
        .push(WatchPlanTraceOp::Unwatch { path: path.clone() });
    }

    fn is_dir_gone(&self, _entry: &NativeWatchEntry, err: &bool) -> bool {
      *err
    }
  }

  let mut ops_backend = TraceOps {
    ops: Vec::new(),
    fail_watch,
  };
  let mut errors = Vec::new();
  let retained_fallback = apply_watch_plan(
    &mut active_os_watches,
    &desired,
    &watches,
    &mut ops_backend,
    |entry, _err, gone| {
      errors.push((entry.logical_path.clone(), gone));
    },
  );

  let mut active: Vec<(InternedPath, bool)> = active_os_watches
    .into_iter()
    .map(|(p, m)| (p, m == RecursiveMode::Recursive))
    .collect();
  active.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));

  WatchPlanTraceResult {
    ops: ops_backend.ops,
    active,
    errors,
    retained_fallback,
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacosBatchFailure {
  WatchStartFailed,
  MaxFilesWatchOriginNone,
}

#[derive(Debug)]
pub struct MacosFlushResult {
  pub errors: Vec<InternedPath>,
  pub retained_fallback: bool,
  pub stream_running: bool,
  pub reset_count: usize,
  pub effective_limit: usize,
  pub registered: Vec<(InternedPath, bool)>,
}

/// Drives `flush_macos_plan` directly against an injectable `MacosBatchOps`
/// backend so stream-start failure and recovery paths can be tested deterministically.
pub struct MacosFlushHarness {
  dirs: SlotMap<DirId, ()>,
  watches: SlotMap<OsWatchId, NativeWatchEntry>,
  registered_os_watches: InternedPathMap<RecursiveMode>,
  stream_running: bool,
  effective_limit: usize,
  reset_count: usize,
}

impl MacosFlushHarness {
  pub fn new(limit: usize) -> Self {
    Self {
      dirs: SlotMap::with_key(),
      watches: SlotMap::with_key(),
      registered_os_watches: InternedPathMap::default(),
      stream_running: false,
      effective_limit: limit.max(1),
      reset_count: 0,
    }
  }

  pub fn add_watch(
    &mut self,
    logical_path: InternedPath,
    canonical_path: InternedPath,
    parent_watches: Vec<InternedPath>,
  ) {
    let logical_path = normalize_dir_path(&logical_path);
    let canonical_path = normalize_dir_path(&canonical_path);
    let watch_path = canonical_path.clone();
    let dir_id = self.dirs.insert(());
    self.watches.insert(NativeWatchEntry {
      dir_id,
      logical_path,
      canonical_path,
      watch_path,
      parent_watches: parent_watches
        .into_iter()
        .map(|p| normalize_dir_path(&p))
        .collect(),
      active: false,
    });
  }

  pub fn flush(
    &mut self,
    mut is_symlink: impl FnMut(&InternedPath) -> bool,
    mut on_batch: impl FnMut(usize) -> Option<MacosBatchFailure>,
  ) -> MacosFlushResult {
    struct MockOps<'a, F> {
      reset_count: &'a mut usize,
      on_batch: F,
    }
    impl<F: FnMut(usize) -> Option<MacosBatchFailure>> MacosBatchOps for MockOps<'_, F> {
      fn update_paths(&mut self, ops: Vec<PathOp>) -> Result<(), MacosBatchError> {
        match (self.on_batch)(ops.len()) {
          None => Ok(()),
          Some(MacosBatchFailure::WatchStartFailed) => Err(MacosBatchError {
            source: notify::Error::new(ErrorKind::WatchStartFailed),
            origin_present: false,
            remaining_len: 0,
          }),
          Some(MacosBatchFailure::MaxFilesWatchOriginNone) => Err(MacosBatchError {
            source: notify::Error::new(ErrorKind::MaxFilesWatch),
            origin_present: false,
            remaining_len: 0,
          }),
        }
      }

      fn is_dir_gone(&self, _entry: &NativeWatchEntry, _err: &notify::Error) -> bool {
        false
      }

      fn is_path_gone(&self, _path: &InternedPath, _err: &notify::Error) -> bool {
        false
      }

      fn reset_watcher(&mut self) {
        *self.reset_count += 1;
      }
    }

    let mut ops = MockOps {
      reset_count: &mut self.reset_count,
      on_batch: &mut on_batch,
    };
    let mut errors = Vec::new();
    let retained_fallback = flush_macos_plan(
      &mut self.registered_os_watches,
      &mut self.stream_running,
      &self.watches,
      &mut self.effective_limit,
      &mut ops,
      &mut is_symlink,
      |entry, _err, _gone| {
        errors.push(entry.logical_path.clone());
      },
    );
    errors.sort_by(|a, b| a.as_str().cmp(b.as_str()));

    let mut registered: Vec<(InternedPath, bool)> = self
      .registered_os_watches
      .iter()
      .map(|(p, m)| (p.clone(), *m == RecursiveMode::Recursive))
      .collect();
    registered.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));

    MacosFlushResult {
      errors,
      retained_fallback,
      stream_running: self.stream_running,
      reset_count: self.reset_count,
      effective_limit: self.effective_limit,
      registered,
    }
  }
}

/// Computes `plan_macos_watches` directly for synthetic `(logical, canonical, parents)` entries.
pub fn plan_macos_watch_entries(
  entries: Vec<(InternedPath, InternedPath, Vec<InternedPath>)>,
  limit: usize,
  mut is_symlink: impl FnMut(&InternedPath) -> bool,
) -> Vec<(InternedPath, bool)> {
  let mut dirs: SlotMap<DirId, ()> = SlotMap::with_key();
  let mut watches: SlotMap<OsWatchId, NativeWatchEntry> = SlotMap::with_key();
  for (logical, canonical, parents) in entries {
    let logical = normalize_dir_path(&logical);
    let canonical = normalize_dir_path(&canonical);
    let dir_id = dirs.insert(());
    watches.insert(NativeWatchEntry {
      dir_id,
      logical_path: logical,
      canonical_path: canonical.clone(),
      watch_path: canonical,
      parent_watches: parents
        .into_iter()
        .map(|p| normalize_dir_path(&p))
        .collect(),
      active: false,
    });
  }
  let active = InternedPathMap::default();
  let planned = plan_macos_watches(&watches, &active, limit, false, &mut is_symlink);
  let mut out: Vec<(InternedPath, bool)> = planned
    .into_iter()
    .map(|(p, (m, _))| (p, m == RecursiveMode::Recursive))
    .collect();
  out.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
  out
}

/// Routes a synthetic remove (or rename-from) `notify::Event` through
/// `common::route_notify_event` and returns the watched directory paths that
/// received a self-remove (`filename: None, kind: Remove`) notification.
pub fn route_ancestor_remove_targets(
  watched_dirs: &[InternedPath],
  event_path: InternedPath,
  rename_any: bool,
) -> Vec<InternedPath> {
  let mut dirs: SlotMap<DirId, InternedPath> = SlotMap::with_key();
  let mut router = RouterState::default();
  for dir in watched_dirs {
    let norm = normalize_dir_path(dir);
    let dir_id = dirs.insert(norm.clone());
    router.insert(norm, dir_id);
  }
  let router = Mutex::new(router);
  let kind = if rename_any {
    EventKind::Modify(ModifyKind::Name(RenameMode::Any))
  } else {
    EventKind::Remove(RemoveKind::Folder)
  };
  let event = Event::new(kind).add_path(os_dir_path(&event_path).as_std_path().to_path_buf());
  let delivered = Mutex::new(Vec::new());
  route_notify_event(event, &router, &|ev| {
    if let OsEvent::Entry {
      dir_id,
      filename: None,
      kind: crate::FsEventKind::Remove,
      ..
    } = ev
      && let Some(path) = dirs.get(dir_id)
    {
      delivered.lock().expect("delivered lock").push(path.clone());
    }
  });
  let mut out = delivered.into_inner().expect("delivered inner");
  out.sort_by(|a, b| a.as_str().cmp(b.as_str()));
  out
}

#[derive(Debug)]
pub struct MacosBatchTraceResult {
  pub ops: Vec<WatchPlanTraceOp>,
  pub registered: Vec<(InternedPath, bool)>,
  pub errors: Vec<InternedPath>,
  pub retained_fallback: bool,
  pub stream_running: bool,
}

/// Runs `macos::execute_macos_batch` directly with a per-`PathOp` failure
/// injector (`origin_present = true`) to verify fallback retention and op order.
pub fn run_macos_batch_single_op_failure_trace(
  initial_registered: Vec<(InternedPath, bool)>,
  watched_dirs: Vec<InternedPath>,
  desired_plan: Vec<(InternedPath, bool, Vec<InternedPath>)>,
  fail_op: impl FnMut(&InternedPath, bool) -> bool,
) -> MacosBatchTraceResult {
  run_macos_batch_with_parents_failure_trace(
    initial_registered,
    watched_dirs.into_iter().map(|p| (p, Vec::new())).collect(),
    desired_plan,
    fail_op,
  )
}

pub fn run_macos_batch_with_parents_failure_trace(
  initial_registered: Vec<(InternedPath, bool)>,
  watched_entries: Vec<(InternedPath, Vec<InternedPath>)>,
  desired_plan: Vec<(InternedPath, bool, Vec<InternedPath>)>,
  mut fail_op: impl FnMut(&InternedPath, bool) -> bool,
) -> MacosBatchTraceResult {
  let mut dirs: SlotMap<DirId, ()> = SlotMap::with_key();
  let mut watches: SlotMap<OsWatchId, NativeWatchEntry> = SlotMap::with_key();
  let mut by_path: InternedPathMap<OsWatchId> = InternedPathMap::default();
  for (path, parent_watches) in watched_entries {
    let norm = normalize_dir_path(&path);
    let dir_id = dirs.insert(());
    let watch_id = watches.insert(NativeWatchEntry {
      dir_id,
      logical_path: norm.clone(),
      canonical_path: norm.clone(),
      watch_path: norm.clone(),
      parent_watches: parent_watches
        .into_iter()
        .map(|p| normalize_dir_path(&p))
        .collect(),
      active: true,
    });
    by_path.insert(norm, watch_id);
  }

  let mut registered_os_watches: InternedPathMap<RecursiveMode> = initial_registered
    .into_iter()
    .map(|(p, rec)| {
      (
        normalize_dir_path(&p),
        if rec {
          RecursiveMode::Recursive
        } else {
          RecursiveMode::NonRecursive
        },
      )
    })
    .collect();
  let mut stream_running = !registered_os_watches.is_empty();

  let mut desired: InternedPathMap<(RecursiveMode, Vec<OsWatchId>)> = InternedPathMap::default();
  for (root, rec, members) in desired_plan {
    let mode = if rec {
      RecursiveMode::Recursive
    } else {
      RecursiveMode::NonRecursive
    };
    let member_ids = members
      .into_iter()
      .filter_map(|m| by_path.get(&normalize_dir_path(&m)).copied())
      .collect();
    desired.insert(normalize_dir_path(&root), (mode, member_ids));
  }

  struct SingleOpMock<'a, F> {
    ops: Vec<WatchPlanTraceOp>,
    fail_op: &'a mut F,
  }
  impl<F: FnMut(&InternedPath, bool) -> bool> MacosBatchOps for SingleOpMock<'_, F> {
    fn update_paths(&mut self, ops: Vec<PathOp>) -> Result<(), MacosBatchError> {
      let total = ops.len();
      for (idx, op) in ops.into_iter().enumerate() {
        let trace_op = match &op {
          PathOp::Watch(path, cfg) => {
            let raw = path.to_str().expect("utf8 path in test");
            let p = normalize_dir_path(&InternedPath::from(raw.cow_replace('\\', "/").as_ref()));
            let rec = cfg.recursive_mode() == RecursiveMode::Recursive;
            WatchPlanTraceOp::Watch {
              path: p,
              recursive: rec,
            }
          }
          PathOp::Unwatch(path) => {
            let raw = path.to_str().expect("utf8 path in test");
            let p = normalize_dir_path(&InternedPath::from(raw.cow_replace('\\', "/").as_ref()));
            WatchPlanTraceOp::Unwatch { path: p }
          }
          _ => unreachable!("unexpected PathOp variant"),
        };
        self.ops.push(trace_op.clone());
        if let WatchPlanTraceOp::Watch { path, recursive } = trace_op
          && (self.fail_op)(&path, recursive)
        {
          return Err(MacosBatchError {
            source: notify::Error::generic("transient watch failure"),
            origin_present: true,
            remaining_len: total.saturating_sub(idx + 1),
          });
        }
      }
      Ok(())
    }

    fn is_dir_gone(&self, _entry: &NativeWatchEntry, _err: &notify::Error) -> bool {
      false
    }

    fn is_path_gone(&self, _path: &InternedPath, _err: &notify::Error) -> bool {
      false
    }

    fn reset_watcher(&mut self) {}
  }

  let mut backend = SingleOpMock {
    ops: Vec::new(),
    fail_op: &mut fail_op,
  };
  let mut errors = Vec::new();
  let outcome = execute_macos_batch(
    &mut registered_os_watches,
    &mut stream_running,
    &desired,
    &watches,
    &mut backend,
    &mut |entry, _err, _gone| {
      errors.push(entry.logical_path.clone());
    },
  );
  let retained_fallback = matches!(
    outcome,
    BatchOutcome::Done {
      retained_fallback: true
    }
  );
  errors.sort_by(|a, b| a.as_str().cmp(b.as_str()));

  let mut registered: Vec<(InternedPath, bool)> = registered_os_watches
    .into_iter()
    .map(|(p, m)| (p, m == RecursiveMode::Recursive))
    .collect();
  registered.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));

  MacosBatchTraceResult {
    ops: backend.ops,
    registered,
    errors,
    retained_fallback,
    stream_running,
  }
}

/// Drives `windows::plan_windows_watches` across sequential acquire/release steps
/// to verify hysteresis reuse of active recursive roots.
pub struct WindowsPlanHarness {
  dirs: SlotMap<DirId, ()>,
  watches: SlotMap<OsWatchId, NativeWatchEntry>,
  by_path: InternedPathMap<OsWatchId>,
  active: InternedPathMap<RecursiveMode>,
  limit: usize,
}

impl WindowsPlanHarness {
  pub fn new(limit: usize) -> Self {
    Self {
      dirs: SlotMap::with_key(),
      watches: SlotMap::with_key(),
      by_path: InternedPathMap::default(),
      active: InternedPathMap::default(),
      limit: limit.max(1),
    }
  }

  pub fn add(&mut self, path: InternedPath) {
    let norm = normalize_dir_path(&path);
    if self.by_path.contains_key(&norm) {
      return;
    }
    let dir_id = self.dirs.insert(());
    let watch_id = self.watches.insert(NativeWatchEntry {
      dir_id,
      logical_path: norm.clone(),
      canonical_path: norm.clone(),
      watch_path: norm.clone(),
      parent_watches: SmallVec::new(),
      active: true,
    });
    self.by_path.insert(norm, watch_id);
  }

  pub fn remove(&mut self, path: &InternedPath) {
    let norm = normalize_dir_path(path);
    if let Some(watch_id) = self.by_path.remove(&norm)
      && let Some(entry) = self.watches.remove(watch_id)
    {
      self.dirs.remove(entry.dir_id);
    }
  }

  pub fn plan_step(
    &mut self,
    mut is_symlink: impl FnMut(&InternedPath) -> bool,
  ) -> Vec<(InternedPath, bool)> {
    let desired = plan_windows_watches(&self.watches, &self.active, self.limit, &mut is_symlink);
    self.active = desired
      .into_iter()
      .map(|(p, (mode, _))| (p, mode))
      .collect();
    let mut out: Vec<(InternedPath, bool)> = self
      .active
      .iter()
      .map(|(p, mode)| (p.clone(), *mode == RecursiveMode::Recursive))
      .collect();
    out.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
    out
  }
}

#[derive(Clone, Copy)]
pub struct ProbeWatchHandle {
  dir_id: crate::graph::DirId,
  watch_id: crate::graph::OsWatchId,
}

#[cfg(target_os = "windows")]
type ReducePlanProbeSource = crate::event_source::windows::WindowsEventSource;
#[cfg(not(target_os = "windows"))]
type ReducePlanProbeSource = crate::event_source::macos::MacosEventSource;

pub struct NativeReducePlanProbe {
  source: ReducePlanProbeSource,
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
      source: ReducePlanProbeSource::with_watch_limit(sink, limit),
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
        && filename.is_some()
      {
        return Some((filename, kind));
      }
    }
  }

  pub async fn recv_self_remove_for_dir(
    &mut self,
    handle: ProbeWatchHandle,
    timeout: std::time::Duration,
  ) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
      let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
      if remaining.is_zero() {
        return false;
      }
      let Some(ev) = tokio::time::timeout(remaining, self.rx.recv())
        .await
        .ok()
        .flatten()
      else {
        return false;
      };
      if let crate::event_source::OsEvent::Entry {
        dir_id,
        filename: None,
        kind: crate::FsEventKind::Remove,
        ..
      } = ev
        && dir_id == handle.dir_id
      {
        return true;
      }
    }
  }

  pub fn close(&mut self) {
    use crate::event_source::WatchEventSource;
    self.source.close();
  }
}
