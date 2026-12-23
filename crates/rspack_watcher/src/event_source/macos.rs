#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::sync::{Arc, Mutex};

use notify::{ErrorKind, PathOp, RecommendedWatcher, RecursiveMode, Watcher};
use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
use slotmap::SlotMap;

use super::{
  EventSink, OsEvent, WatchEventSource,
  common::{
    NativeWatchEntry, RouterState, canonical_dir_key, create_recommended_watcher,
    is_notify_dir_gone, is_notify_path_gone, is_symlink_dir, os_watch_path,
  },
  watch_plan::{
    collect_transitioned_dirs, covering_recursive_watch, path_matches_invalidated,
    plan_limited_watches, snapshot_watch_coverage,
  },
};
use crate::{
  graph::{DirId, OsWatchId},
  paths::{normalize_dir_path, os_dir_path},
};

/// Matches watchpack's macOS `watcherLimit` (20) and stays within notify 9's
/// process-wide FSEvents path budget (`floor(soft RLIMIT_NOFILE / 12) = 21` at
/// macOS's default soft descriptor limit of 256).
pub(crate) const DEFAULT_MACOS_WATCH_LIMIT: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
enum PlannedOpKind {
  Watch(RecursiveMode),
  Unwatch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PlannedOp {
  path: InternedPath,
  kind: PlannedOpKind,
}

impl PlannedOp {
  fn to_path_op(&self) -> PathOp {
    let std_path = os_dir_path(&self.path).as_std_path().to_path_buf();
    match self.kind {
      PlannedOpKind::Watch(RecursiveMode::Recursive) => PathOp::watch_recursive(std_path),
      PlannedOpKind::Watch(RecursiveMode::NonRecursive) => PathOp::watch_non_recursive(std_path),
      // TODO(notify): Fix FSEvents unwatch upstream to prefer the original registration.
      // Until upstream fixes `watched_path`, `flush_macos_plan` rebuilds from a fresh
      // watcher whenever an `Unwatch` target has been repointed through a symlink.
      // https://github.com/stormslowly/rspack-pr-reproductions/tree/main/275-17966-b0979a9
      PlannedOpKind::Unwatch => PathOp::unwatch(std_path),
    }
  }
}

fn apply_op_to_state(registered: &mut InternedPathMap<RecursiveMode>, op: &PlannedOp) {
  match op.kind {
    PlannedOpKind::Watch(mode) => {
      registered.insert(op.path.clone(), mode);
    }
    PlannedOpKind::Unwatch => {
      registered.remove(&op.path);
    }
  }
}

fn build_diff_ops(
  registered: &InternedPathMap<RecursiveMode>,
  desired: &InternedPathMap<(RecursiveMode, Vec<OsWatchId>)>,
) -> Vec<PlannedOp> {
  let mut rec_watches: Vec<InternedPath> = Vec::new();
  let mut non_rec_watches: Vec<InternedPath> = Vec::new();
  for (path, (mode, _)) in desired {
    if registered.get(path) == Some(mode) {
      continue;
    }
    if *mode == RecursiveMode::Recursive {
      rec_watches.push(path.clone());
    } else {
      non_rec_watches.push(path.clone());
    }
  }
  let mut unwatches: Vec<InternedPath> = registered
    .keys()
    .filter(|path| !desired.contains_key(*path))
    .cloned()
    .collect();
  rec_watches.sort_by(|a, b| a.as_str().cmp(b.as_str()));
  unwatches.sort_by(|a, b| a.as_str().cmp(b.as_str()));
  non_rec_watches.sort_by(|a, b| a.as_str().cmp(b.as_str()));

  let mut ops = Vec::with_capacity(rec_watches.len() + unwatches.len() + non_rec_watches.len());
  for path in rec_watches {
    ops.push(PlannedOp {
      path,
      kind: PlannedOpKind::Watch(RecursiveMode::Recursive),
    });
  }
  for path in unwatches {
    ops.push(PlannedOp {
      path,
      kind: PlannedOpKind::Unwatch,
    });
  }
  for path in non_rec_watches {
    ops.push(PlannedOp {
      path,
      kind: PlannedOpKind::Watch(RecursiveMode::NonRecursive),
    });
  }
  ops
}

fn build_fresh_watch_ops(
  desired: &InternedPathMap<(RecursiveMode, Vec<OsWatchId>)>,
) -> Vec<PlannedOp> {
  let mut ops: Vec<PlannedOp> = desired
    .iter()
    .map(|(path, (mode, _))| PlannedOp {
      path: path.clone(),
      kind: PlannedOpKind::Watch(*mode),
    })
    .collect();
  ops.sort_by(|a, b| {
    let a_rec = matches!(a.kind, PlannedOpKind::Watch(RecursiveMode::Recursive));
    let b_rec = matches!(b.kind, PlannedOpKind::Watch(RecursiveMode::Recursive));
    b_rec
      .cmp(&a_rec)
      .then_with(|| a.path.as_str().cmp(b.path.as_str()))
  });
  ops
}

pub(crate) struct MacosBatchError {
  pub(crate) source: notify::Error,
  pub(crate) origin_present: bool,
  pub(crate) remaining_len: usize,
}

pub(crate) trait MacosBatchOps {
  fn update_paths(&mut self, ops: Vec<PathOp>) -> Result<(), MacosBatchError>;
  fn is_dir_gone(&self, entry: &NativeWatchEntry, err: &notify::Error) -> bool;
  fn is_path_gone(&self, path: &InternedPath, err: &notify::Error) -> bool;
  fn unwatch_path_repointed(&self, _path: &InternedPath) -> bool {
    false
  }
  fn reset_watcher(&mut self);
}

#[derive(Debug)]
enum RebuildOutcome {
  Done { retained_fallback: bool },
  HitMaxFilesWatch { err: notify::Error },
  StreamStartFailed { err: notify::Error, retryable: bool },
}

fn desired_shape_matches(
  prev: &InternedPathMap<RecursiveMode>,
  desired: &InternedPathMap<(RecursiveMode, Vec<OsWatchId>)>,
) -> bool {
  prev.len() == desired.len()
    && prev
      .iter()
      .all(|(path, mode)| desired.get(path).is_some_and(|(m, _)| m == mode))
}

fn snapshot_desired_shape(
  desired: &InternedPathMap<(RecursiveMode, Vec<OsWatchId>)>,
) -> InternedPathMap<RecursiveMode> {
  desired
    .iter()
    .map(|(path, (mode, _))| (path.clone(), *mode))
    .collect()
}

#[derive(Default)]
pub(crate) struct MacosWatchState {
  pub(crate) registered_os_watches: InternedPathMap<RecursiveMode>,
  pub(crate) stream_running: bool,
}

fn report_uncovered_entries<O: MacosBatchOps>(
  state: &MacosWatchState,
  watches: &SlotMap<OsWatchId, NativeWatchEntry>,
  ops_backend: &O,
  err: &notify::Error,
  on_watch_error: &mut impl FnMut(&NativeWatchEntry, &notify::Error, bool),
) {
  for entry in watches.values() {
    let covered = state.stream_running
      && (state.registered_os_watches.contains_key(&entry.watch_path)
        || covering_recursive_watch(&state.registered_os_watches, &entry.watch_path).is_some());
    if !covered {
      let gone = ops_backend.is_dir_gone(entry, err);
      on_watch_error(entry, err, gone);
    }
  }
}

/// Rebuilds the macOS FSEvents watcher from a clean empty state, installing
/// only `Watch` operations for `desired` (never mixing stale `Unwatch` ops
/// with partial failure recovery). Any failed `Recursive` watch falls back to
/// watching its surviving members individually as `NonRecursive`.
fn rebuild_from_scratch<O: MacosBatchOps>(
  state: &mut MacosWatchState,
  reset_watcher: bool,
  desired: &InternedPathMap<(RecursiveMode, Vec<OsWatchId>)>,
  previous_recursive: &[InternedPath],
  watches: &SlotMap<OsWatchId, NativeWatchEntry>,
  ops_backend: &mut O,
  on_watch_error: &mut impl FnMut(&NativeWatchEntry, &notify::Error, bool),
) -> RebuildOutcome {
  if reset_watcher {
    ops_backend.reset_watcher();
  }
  state.registered_os_watches.clear();
  state.stream_running = false;

  let mut pending = build_fresh_watch_ops(desired);
  let mut retained_fallback = false;
  let mut fallback_members: InternedPathMap<Vec<OsWatchId>> = InternedPathMap::default();
  let mut fallback_recursive_members: InternedPathMap<Vec<OsWatchId>> = InternedPathMap::default();
  let mut scheduled_fallbacks: InternedPathSet = InternedPathSet::default();
  let mut failed_fallback_recursive: InternedPathSet = InternedPathSet::default();

  while !pending.is_empty() {
    let total = pending.len();
    let path_ops: Vec<PathOp> = pending.iter().map(PlannedOp::to_path_op).collect();
    match ops_backend.update_paths(path_ops) {
      Ok(()) => {
        for op in &pending {
          apply_op_to_state(&mut state.registered_os_watches, op);
        }
        state.stream_running = !state.registered_os_watches.is_empty();
        return RebuildOutcome::Done { retained_fallback };
      }
      Err(err) => {
        if !err.origin_present {
          for op in &pending {
            apply_op_to_state(&mut state.registered_os_watches, op);
          }
          state.stream_running = false;
          let retryable = matches!(
            err.source.kind,
            ErrorKind::MaxFilesWatch | ErrorKind::WatchStartFailed
          );
          return RebuildOutcome::StreamStartFailed {
            err: err.source,
            retryable,
          };
        }

        let applied_count = total.saturating_sub(err.remaining_len + 1);
        for op in &pending[..applied_count] {
          apply_op_to_state(&mut state.registered_os_watches, op);
        }
        if applied_count > 0 {
          state.stream_running = !state.registered_os_watches.is_empty();
        }
        let failed_op = pending[applied_count].clone();
        let mut remaining: Vec<PlannedOp> = pending.split_off(applied_count + 1);

        if matches!(err.source.kind, ErrorKind::MaxFilesWatch) {
          return RebuildOutcome::HitMaxFilesWatch { err: err.source };
        }

        match failed_op.kind {
          PlannedOpKind::Watch(RecursiveMode::Recursive) => {
            if let Some(prev_members) = fallback_recursive_members.remove(&failed_op.path) {
              failed_fallback_recursive.insert(failed_op.path.clone());
              for id in prev_members {
                if let Some(entry) = watches.get(id) {
                  let gone = ops_backend.is_dir_gone(entry, &err.source);
                  on_watch_error(entry, &err.source, gone);
                }
              }
            } else {
              failed_fallback_recursive.insert(failed_op.path.clone());
              let member_ids: &[OsWatchId] = desired
                .get(&failed_op.path)
                .map_or(&[], |(_, ids)| ids.as_slice());
              let root_gone = ops_backend.is_path_gone(&failed_op.path, &err.source);
              for &id in member_ids {
                let Some(entry) = watches.get(id) else {
                  continue;
                };
                let target = &entry.watch_path;
                if (target == &failed_op.path || root_gone)
                  && ops_backend.is_dir_gone(entry, &err.source)
                {
                  on_watch_error(entry, &err.source, true);
                  continue;
                }
                if state.registered_os_watches.contains_key(target)
                  || covering_recursive_watch(&state.registered_os_watches, target).is_some()
                {
                  retained_fallback = true;
                  continue;
                }
                fallback_members.entry(target.clone()).or_default().push(id);
                if scheduled_fallbacks.insert(target.clone()) {
                  remaining.push(PlannedOp {
                    path: target.clone(),
                    kind: PlannedOpKind::Watch(RecursiveMode::NonRecursive),
                  });
                  retained_fallback = true;
                }
              }
            }
          }
          PlannedOpKind::Watch(RecursiveMode::NonRecursive) => {
            let member_ids: &[OsWatchId] = fallback_members
              .get(&failed_op.path)
              .map(Vec::as_slice)
              .filter(|ids| !ids.is_empty())
              .or_else(|| {
                desired
                  .get(&failed_op.path)
                  .filter(|(mode, _)| *mode == RecursiveMode::NonRecursive)
                  .map(|(_, ids)| ids.as_slice())
              })
              .unwrap_or(&[]);
            let covering_prev = previous_recursive
              .iter()
              .filter(|root| {
                !failed_fallback_recursive.contains(*root)
                  && (**root == failed_op.path
                    || failed_op.path.as_path().starts_with(root.as_path()))
              })
              .max_by_key(|root| root.as_str().len())
              .cloned();
            for &id in member_ids {
              let Some(entry) = watches.get(id) else {
                continue;
              };
              let gone = ops_backend.is_dir_gone(entry, &err.source);
              if !gone && let Some(prev_root) = &covering_prev {
                retained_fallback = true;
                if state.registered_os_watches.get(prev_root) != Some(&RecursiveMode::Recursive) {
                  let list = fallback_recursive_members
                    .entry(prev_root.clone())
                    .or_default();
                  let need_schedule = list.is_empty();
                  list.push(id);
                  if need_schedule {
                    remaining.push(PlannedOp {
                      path: prev_root.clone(),
                      kind: PlannedOpKind::Watch(RecursiveMode::Recursive),
                    });
                  }
                }
              } else {
                on_watch_error(entry, &err.source, gone);
              }
            }
          }
          PlannedOpKind::Unwatch => {}
        }

        pending = remaining;
      }
    }
  }

  RebuildOutcome::Done { retained_fallback }
}

/// Applies the macOS watch plan with a fast incremental diff on the happy path
/// and a clean watcher rebuild (plus automatic limit tightening on
/// `MaxFilesWatch` / `WatchStartFailed`) whenever the watcher is invalidated,
/// an unwatch path was repointed, or the incremental batch fails.
pub(crate) fn flush_macos_plan<O: MacosBatchOps, F>(
  state: &mut MacosWatchState,
  needs_rebuild: bool,
  watches: &SlotMap<OsWatchId, NativeWatchEntry>,
  effective_limit: &mut usize,
  ops_backend: &mut O,
  mut is_symlink: F,
  mut on_watch_error: impl FnMut(&NativeWatchEntry, &notify::Error, bool),
) -> bool
where
  F: FnMut(&InternedPath) -> bool,
{
  let mut force_reduce = false;
  let mut must_rebuild = needs_rebuild || !state.stream_running;
  let mut dirty_watcher = needs_rebuild || !state.registered_os_watches.is_empty();
  let previous_recursive: Vec<InternedPath> = if state.stream_running && !needs_rebuild {
    state
      .registered_os_watches
      .iter()
      .filter_map(|(path, mode)| (*mode == RecursiveMode::Recursive).then_some(path.clone()))
      .collect()
  } else {
    Vec::new()
  };
  let mut last_failed: Option<(InternedPathMap<RecursiveMode>, notify::Error)> = None;
  let empty_active = InternedPathMap::default();

  loop {
    let active_for_plan = if state.stream_running && !must_rebuild {
      &state.registered_os_watches
    } else {
      &empty_active
    };
    let desired = plan_limited_watches(
      watches,
      active_for_plan,
      *effective_limit,
      force_reduce,
      &mut is_symlink,
    );
    if let Some((prev_shape, prev_err)) = &last_failed
      && desired_shape_matches(prev_shape, &desired)
    {
      report_uncovered_entries(state, watches, ops_backend, prev_err, &mut on_watch_error);
      return true;
    }

    // Fast path: stream is healthy and no rebuild was requested.
    if !must_rebuild {
      let diff = build_diff_ops(&state.registered_os_watches, &desired);
      if diff.is_empty() {
        return false;
      }
      let has_repointed_unwatch = diff.iter().any(|op| {
        op.kind == PlannedOpKind::Unwatch && ops_backend.unwatch_path_repointed(&op.path)
      });
      if !has_repointed_unwatch {
        let path_ops: Vec<PathOp> = diff.iter().map(PlannedOp::to_path_op).collect();
        match ops_backend.update_paths(path_ops) {
          Ok(()) => {
            for op in &diff {
              apply_op_to_state(&mut state.registered_os_watches, op);
            }
            state.stream_running = !state.registered_os_watches.is_empty();
            return false;
          }
          Err(err)
            if matches!(
              err.source.kind,
              ErrorKind::MaxFilesWatch | ErrorKind::WatchStartFailed
            ) =>
          {
            if !err.origin_present {
              for op in &diff {
                apply_op_to_state(&mut state.registered_os_watches, op);
              }
              state.stream_running = false;
            } else {
              let applied_count = diff.len().saturating_sub(err.remaining_len + 1);
              for op in &diff[..applied_count] {
                apply_op_to_state(&mut state.registered_os_watches, op);
              }
              if applied_count > 0 {
                state.stream_running = !state.registered_os_watches.is_empty();
              }
            }
            dirty_watcher = true;
            let target_cap = (*effective_limit).min(desired.len());
            if target_cap > 1 {
              let prev_shape = snapshot_desired_shape(&desired);
              *effective_limit = (target_cap / 2).max(1);
              force_reduce = true;
              must_rebuild = true;
              last_failed = Some((prev_shape, err.source));
              continue;
            }
            // Fall through to clean rebuild at limit 1.
          }
          Err(_) => {
            dirty_watcher = true;
            // Fall through to clean rebuild from empty state so single-op errors
            // never leave stale watches or require partial batch surgery.
          }
        }
      } else {
        dirty_watcher = true;
      }
      must_rebuild = true;
    }

    let outcome = rebuild_from_scratch(
      state,
      dirty_watcher,
      &desired,
      &previous_recursive,
      watches,
      ops_backend,
      &mut on_watch_error,
    );
    dirty_watcher = true;
    match outcome {
      RebuildOutcome::Done { retained_fallback } => return retained_fallback,
      RebuildOutcome::StreamStartFailed {
        err,
        retryable: false,
      } => {
        report_uncovered_entries(state, watches, ops_backend, &err, &mut on_watch_error);
        return true;
      }
      RebuildOutcome::HitMaxFilesWatch { err }
      | RebuildOutcome::StreamStartFailed {
        err,
        retryable: true,
      } => {
        let target_cap = (*effective_limit).min(desired.len());
        if target_cap > 1 {
          let prev_shape = snapshot_desired_shape(&desired);
          *effective_limit = (target_cap / 2).max(1);
          force_reduce = true;
          last_failed = Some((prev_shape, err));
          continue;
        }
        report_uncovered_entries(state, watches, ops_backend, &err, &mut on_watch_error);
        return true;
      }
    }
  }
}

/// macOS native watch adapter backed by FSEvents (`notify::RecommendedWatcher`).
///
/// Batches plan transitions through `Watcher::update_paths` (one stream rebuild
/// per flush), folds excess paths via `reduce_plan` with a watchpack-aligned
/// default limit (20) and 10% hysteresis, and rebuilds cleanly from scratch on
/// invalidation, repointed symlinks, or batch errors.
pub(crate) struct MacosEventSource {
  watcher: Option<RecommendedWatcher>,
  sink: EventSink,
  router: Arc<Mutex<RouterState>>,
  watches: SlotMap<OsWatchId, NativeWatchEntry>,
  watch_limit: usize,
  effective_limit: usize,
  plan_dirty: bool,
  needs_rebuild: bool,
  watch_state: MacosWatchState,
  stream_failed_previously: bool,
}

impl MacosEventSource {
  pub(crate) fn new(sink: EventSink) -> Self {
    Self::with_watch_limit(sink, DEFAULT_MACOS_WATCH_LIMIT)
  }

  pub(crate) fn with_watch_limit(sink: EventSink, watch_limit: usize) -> Self {
    let limit = watch_limit.max(1);
    let router = Arc::new(Mutex::new(RouterState::default()));
    let watcher = create_recommended_watcher(Arc::clone(&router), Arc::clone(&sink));
    Self {
      watcher: Some(watcher),
      sink,
      router,
      watches: SlotMap::with_key(),
      watch_limit: limit,
      effective_limit: limit,
      plan_dirty: false,
      needs_rebuild: false,
      watch_state: MacosWatchState::default(),
      stream_failed_previously: false,
    }
  }
}

impl WatchEventSource for MacosEventSource {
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
    if self.watches.remove(id).is_some() {
      if self.watches.is_empty() {
        self.effective_limit = self.watch_limit;
      }
      self.plan_dirty = true;
    }
  }

  fn invalidate_watch_path(&mut self, dir_path: &InternedPath) {
    let logical_path = normalize_dir_path(dir_path);
    let canonical_path = canonical_dir_key(&logical_path);
    let watch_path = os_watch_path(&logical_path, &canonical_path);
    if self
      .watch_state
      .registered_os_watches
      .keys()
      .any(|root| path_matches_invalidated(root, &logical_path, &canonical_path, &watch_path))
    {
      self.needs_rebuild = true;
      self.plan_dirty = true;
    }
  }

  #[cfg(feature = "testing")]
  fn is_covered_by_recursive(&self, id: OsWatchId) -> bool {
    self.watch_state.stream_running
      && self.watches.get(id).is_some_and(|entry| {
        covering_recursive_watch(&self.watch_state.registered_os_watches, &entry.watch_path)
          .is_some()
      })
  }

  fn flush_plan(&mut self) -> Result<(), Vec<(DirId, rspack_error::Error)>> {
    if !self.plan_dirty {
      return Ok(());
    }
    self.plan_dirty = false;
    self
      .router
      .lock()
      .expect("router lock poisoned")
      .sync_from_entries(self.watches.values());

    let Some(mut watcher) = self.watcher.take() else {
      return Ok(());
    };

    let was_stream_running = self.watch_state.stream_running;
    let before_coverage = if was_stream_running {
      snapshot_watch_coverage(&self.watches, &self.watch_state.registered_os_watches)
    } else {
      Vec::new()
    };

    let mut errors: Vec<(DirId, rspack_error::Error)> = Vec::new();
    let sink = &self.sink;

    struct NotifyMacosOps<'a> {
      watcher: &'a mut RecommendedWatcher,
      router: Arc<Mutex<RouterState>>,
      sink: EventSink,
      was_reset: bool,
    }
    impl MacosBatchOps for NotifyMacosOps<'_> {
      fn update_paths(&mut self, ops: Vec<PathOp>) -> Result<(), MacosBatchError> {
        self
          .watcher
          .update_paths(ops)
          .map_err(|err| MacosBatchError {
            source: err.source,
            origin_present: err.origin.is_some(),
            remaining_len: err.remaining.len(),
          })
      }
      fn is_dir_gone(&self, entry: &NativeWatchEntry, err: &notify::Error) -> bool {
        is_notify_dir_gone(entry, err)
      }
      fn is_path_gone(&self, path: &InternedPath, err: &notify::Error) -> bool {
        is_notify_path_gone(path, err)
      }
      fn unwatch_path_repointed(&self, path: &InternedPath) -> bool {
        if is_symlink_dir(path) {
          return true;
        }
        let std_path = os_dir_path(path);
        match std::fs::canonicalize(std_path.as_std_path()) {
          Ok(canon) => canon
            .to_str()
            .is_some_and(|s| normalize_dir_path(&InternedPath::from(s)) != *path),
          Err(_) => false,
        }
      }
      fn reset_watcher(&mut self) {
        self.was_reset = true;
        *self.watcher =
          create_recommended_watcher(Arc::clone(&self.router), Arc::clone(&self.sink));
      }
    }

    let mut ops = NotifyMacosOps {
      watcher: &mut watcher,
      router: Arc::clone(&self.router),
      sink: Arc::clone(&self.sink),
      was_reset: false,
    };
    let needs_rebuild = std::mem::take(&mut self.needs_rebuild);
    let retained_fallback = flush_macos_plan(
      &mut self.watch_state,
      needs_rebuild,
      &self.watches,
      &mut self.effective_limit,
      &mut ops,
      is_symlink_dir,
      |entry, err, gone| {
        (sink)(OsEvent::DirError {
          dir_id: entry.dir_id,
          gone,
        });
        if !gone {
          errors.push((entry.dir_id, rspack_error::error!(err.to_string())));
        }
      },
    );
    let watcher_was_reset = ops.was_reset;
    if retained_fallback {
      self.plan_dirty = true;
    }

    self.watcher = Some(watcher);
    if self.watches.is_empty() {
      self.stream_failed_previously = false;
    } else if !self.watch_state.stream_running {
      self.stream_failed_previously = true;
    } else if self.stream_failed_previously || watcher_was_reset {
      self.stream_failed_previously = false;
      (self.sink)(OsEvent::RescanAll);
    } else if was_stream_running {
      let empty_reinstalled = InternedPathSet::default();
      let transitioned = collect_transitioned_dirs(
        &before_coverage,
        &self.watches,
        &self.watch_state.registered_os_watches,
        &empty_reinstalled,
      );
      if !transitioned.is_empty() {
        (self.sink)(OsEvent::RescanDirs(transitioned));
      }
    }
    if errors.is_empty() {
      Ok(())
    } else {
      Err(errors)
    }
  }

  fn close(&mut self) {
    self.plan_dirty = false;
    self.needs_rebuild = false;
    self.effective_limit = self.watch_limit;
    self.watch_state.registered_os_watches.clear();
    self.watch_state.stream_running = false;
    self.stream_failed_previously = false;
    self.watches.clear();
    self.router.lock().expect("router lock poisoned").clear();
    self.watcher.take();
  }

  #[cfg(feature = "testing")]
  fn watched_paths(&self) -> Vec<InternedPath> {
    if self.watch_state.stream_running {
      self
        .watch_state
        .registered_os_watches
        .keys()
        .cloned()
        .collect()
    } else {
      Vec::new()
    }
  }
}
