use cow_utils::CowUtils;
use notify::{ErrorKind, PathOp, RecursiveMode};
use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
use slotmap::SlotMap;

use crate::{
  event_source::{
    common::{NativeWatchEntry, is_notify_path_gone},
    macos::{
      MacosBatchError, MacosBatchOps, MacosWatchState, flush_macos_plan, plan_macos_common_roots,
    },
    watch_plan::{WatchPlanOps, apply_watch_plan},
    windows::plan_windows_watches,
  },
  graph::{DirId, OsWatchId},
  paths::normalize_dir_path,
};

pub fn is_notify_permission_denied_path_gone(path: &InternedPath) -> bool {
  let err = notify::Error::io(std::io::Error::new(
    std::io::ErrorKind::PermissionDenied,
    "permission denied",
  ));
  is_notify_path_gone(path, &err)
}

fn build_mock_watches(
  watched_dirs: Vec<InternedPath>,
) -> (
  SlotMap<DirId, ()>,
  SlotMap<OsWatchId, NativeWatchEntry>,
  InternedPathMap<OsWatchId>,
) {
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
      active: true,
    });
    by_path.insert(norm, watch_id);
  }
  (dirs, watches, by_path)
}

fn build_mode_map(entries: Vec<(InternedPath, bool)>) -> InternedPathMap<RecursiveMode> {
  entries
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
    .collect()
}

fn build_desired_map(
  desired_plan: Vec<(InternedPath, bool, Vec<InternedPath>)>,
  by_path: &InternedPathMap<OsWatchId>,
) -> InternedPathMap<(RecursiveMode, Vec<OsWatchId>)> {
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
  desired
}

fn sorted_mode_list(map: &InternedPathMap<RecursiveMode>) -> Vec<(InternedPath, bool)> {
  let mut out: Vec<(InternedPath, bool)> = map
    .iter()
    .map(|(p, m)| (p.clone(), *m == RecursiveMode::Recursive))
    .collect();
  out.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
  out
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
  run_apply_watch_plan_trace_with_reinstall(
    initial_active,
    watched_dirs,
    desired_plan,
    Vec::new(),
    fail_watch,
  )
}

/// Runs `watch_plan::apply_watch_plan` with an explicit set of replaced paths
/// that must be reinstalled even when their path and mode appear unchanged.
pub fn run_apply_watch_plan_trace_with_reinstall(
  initial_active: Vec<(InternedPath, bool)>,
  watched_dirs: Vec<InternedPath>,
  desired_plan: Vec<(InternedPath, bool, Vec<InternedPath>)>,
  reinstall_paths: Vec<InternedPath>,
  fail_watch: impl FnMut(&InternedPath, bool) -> Option<bool>,
) -> WatchPlanTraceResult {
  let (_dirs, watches, by_path) = build_mock_watches(watched_dirs);
  let mut active_os_watches = build_mode_map(initial_active);
  let desired = build_desired_map(desired_plan, &by_path);
  let mut reinstall_set: InternedPathSet = reinstall_paths
    .into_iter()
    .map(|p| normalize_dir_path(&p))
    .collect();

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
    &mut reinstall_set,
    &watches,
    &mut ops_backend,
    |entry, _err, gone| {
      errors.push((entry.logical_path.clone(), gone));
    },
  );

  WatchPlanTraceResult {
    ops: ops_backend.ops,
    active: sorted_mode_list(&active_os_watches),
    errors,
    retained_fallback,
  }
}

pub fn plan_macos_common_root_paths(
  active: Vec<(InternedPath, bool)>,
  watched_dirs: Vec<InternedPath>,
  mut is_symlink: impl FnMut(&InternedPath) -> bool,
) -> Vec<(InternedPath, bool)> {
  let (_dirs, watches, _by_path) = build_mock_watches(watched_dirs);
  let active_map = build_mode_map(active);
  let desired = plan_macos_common_roots(&watches, &active_map, &mut is_symlink);
  let modes: InternedPathMap<RecursiveMode> = desired
    .into_iter()
    .map(|(p, (mode, _))| (p, mode))
    .collect();
  sorted_mode_list(&modes)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacosOpFailure {
  WatchStartFailed,
  TransientWatchError,
}

#[derive(Debug)]
pub struct MacosFlushResult {
  pub errors: Vec<InternedPath>,
  pub retained_fallback: bool,
  pub stream_running: bool,
  pub reset_count: usize,
  pub registered: Vec<(InternedPath, bool)>,
}

/// Drives `flush_macos_plan` against an injectable `MacosBatchOps` backend so
/// stream-start recovery and per-op fallback can be tested deterministically.
#[derive(Default)]
pub struct MacosFlushHarness {
  dirs: SlotMap<DirId, ()>,
  watches: SlotMap<OsWatchId, NativeWatchEntry>,
  watch_state: MacosWatchState,
  reset_count: usize,
}

impl MacosFlushHarness {
  pub fn new() -> Self {
    Self::default()
  }

  pub fn with_initial_registered(
    initial_registered: Vec<(InternedPath, bool)>,
    watched_dirs: Vec<InternedPath>,
  ) -> Self {
    let (dirs, watches, _by_path) = build_mock_watches(watched_dirs);
    let registered_os_watches = build_mode_map(initial_registered);
    Self {
      dirs,
      watches,
      watch_state: MacosWatchState {
        stream_running: !registered_os_watches.is_empty(),
        registered_os_watches,
      },
      reset_count: 0,
    }
  }

  pub fn add_watch(&mut self, logical_path: InternedPath, canonical_path: InternedPath) {
    let logical_path = normalize_dir_path(&logical_path);
    let canonical_path = normalize_dir_path(&canonical_path);
    let watch_path = canonical_path.clone();
    let dir_id = self.dirs.insert(());
    self.watches.insert(NativeWatchEntry {
      dir_id,
      logical_path,
      canonical_path,
      watch_path,
      active: false,
    });
  }

  pub fn flush(
    &mut self,
    is_symlink: impl FnMut(&InternedPath) -> bool,
    fail_watch: impl FnMut(&InternedPath, bool) -> Option<MacosOpFailure>,
  ) -> MacosFlushResult {
    self.flush_inner(is_symlink, fail_watch, false)
  }

  pub fn flush_with_reset_error(
    &mut self,
    is_symlink: impl FnMut(&InternedPath) -> bool,
    fail_watch: impl FnMut(&InternedPath, bool) -> Option<MacosOpFailure>,
  ) -> MacosFlushResult {
    self.flush_inner(is_symlink, fail_watch, true)
  }

  fn flush_inner(
    &mut self,
    mut is_symlink: impl FnMut(&InternedPath) -> bool,
    mut fail_watch: impl FnMut(&InternedPath, bool) -> Option<MacosOpFailure>,
    fail_reset: bool,
  ) -> MacosFlushResult {
    struct MockOps<'a, F> {
      reset_count: &'a mut usize,
      fail_watch: F,
      fail_reset: bool,
    }
    impl<F: FnMut(&InternedPath, bool) -> Option<MacosOpFailure>> MacosBatchOps for MockOps<'_, F> {
      fn update_paths(&mut self, ops: Vec<PathOp>) -> Result<(), MacosBatchError> {
        let total = ops.len();
        for (idx, op) in ops.into_iter().enumerate() {
          if let PathOp::Watch(path, cfg) = op {
            let raw = path.to_str().expect("utf8 path in test");
            let p = normalize_dir_path(&InternedPath::from(raw.cow_replace('\\', "/").as_ref()));
            let rec = cfg.recursive_mode() == RecursiveMode::Recursive;
            if let Some(failure) = (self.fail_watch)(&p, rec) {
              return match failure {
                MacosOpFailure::WatchStartFailed => Err(MacosBatchError {
                  source: notify::Error::new(ErrorKind::WatchStartFailed),
                  origin_present: false,
                  remaining_len: 0,
                }),
                MacosOpFailure::TransientWatchError => Err(MacosBatchError {
                  source: notify::Error::generic("transient watch failure"),
                  origin_present: true,
                  remaining_len: total.saturating_sub(idx + 1),
                }),
              };
            }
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

      fn reset_watcher(&mut self) -> Result<(), notify::Error> {
        *self.reset_count += 1;
        if self.fail_reset {
          return Err(notify::Error::generic("failed to recreate disk watcher"));
        }
        Ok(())
      }
    }

    let mut ops = MockOps {
      reset_count: &mut self.reset_count,
      fail_watch: &mut fail_watch,
      fail_reset,
    };
    let mut errors = Vec::new();
    let retained_fallback = flush_macos_plan(
      &mut self.watch_state,
      false,
      &self.watches,
      &mut ops,
      &mut is_symlink,
      |entry, _err, _gone| {
        errors.push(entry.logical_path.clone());
      },
    );
    errors.sort_by(|a, b| a.as_str().cmp(b.as_str()));

    MacosFlushResult {
      errors,
      retained_fallback,
      stream_running: self.watch_state.stream_running,
      reset_count: self.reset_count,
      registered: sorted_mode_list(&self.watch_state.registered_os_watches),
    }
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
    sorted_mode_list(&self.active)
  }
}
