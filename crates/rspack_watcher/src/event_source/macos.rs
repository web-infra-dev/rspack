#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::sync::{Arc, Mutex};

use notify::{ErrorKind, PathOp, RecommendedWatcher, RecursiveMode, Watcher};
use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
#[cfg(feature = "testing")]
use rspack_util::fx_hash::FxHashSet;
use slotmap::SlotMap;

use super::{
  EventSink, OsEvent, WatchEventSource,
  common::{
    NativeWatchEntry, RouterState, canonical_dir_key, create_recommended_watcher, is_symlink_dir,
    os_watch_path,
  },
  macos_plan::{PlannedOp, PlannedOpKind, diff_to_batch_ops, plan_macos_watches},
  watch_plan::{
    collect_transitioned_dirs, covering_recursive_watch, is_notify_dir_gone, is_notify_path_gone,
    snapshot_watch_coverage,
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

fn apply_op_to_state(registered_os_watches: &mut InternedPathMap<RecursiveMode>, op: &PlannedOp) {
  match op.kind {
    PlannedOpKind::Watch(mode) => {
      registered_os_watches.insert(op.path.clone(), mode);
    }
    PlannedOpKind::Unwatch => {
      registered_os_watches.remove(&op.path);
    }
  }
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
pub(crate) enum BatchOutcome {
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

pub(crate) fn execute_macos_batch<O: MacosBatchOps>(
  state: &mut MacosWatchState,
  desired: &InternedPathMap<(RecursiveMode, Vec<OsWatchId>)>,
  reinstall_paths: &mut InternedPathSet,
  watches: &SlotMap<OsWatchId, NativeWatchEntry>,
  ops_backend: &mut O,
  on_watch_error: &mut impl FnMut(&NativeWatchEntry, &notify::Error, bool),
) -> BatchOutcome {
  let registered_os_watches = &mut state.registered_os_watches;
  let stream_running = &mut state.stream_running;
  reinstall_paths.retain(|path| desired.contains_key(path));
  if !*stream_running && !registered_os_watches.is_empty() {
    // The previous stream failed to start while leaving registrations in
    // notify's internal map. Rebuild the watcher so the retry starts from a
    // clean state and forces a fresh FSEvents stream start.
    ops_backend.reset_watcher();
    registered_os_watches.clear();
  }
  let mut pending = diff_to_batch_ops(registered_os_watches, desired, reinstall_paths);
  if pending
    .iter()
    .any(|op| op.kind == PlannedOpKind::Unwatch && ops_backend.unwatch_path_repointed(&op.path))
  {
    // Work around notify 9's FSEvents `watched_path`, which canonicalizes the
    // unwatch path before matching `reported_path`: if a watched directory (or
    // one of its ancestors) was replaced by a symlink, `Unwatch` could delete
    // another independently watched target instead. Rebuild from a fresh
    // watcher so every surviving desired watch stays intact.
    ops_backend.reset_watcher();
    registered_os_watches.clear();
    reinstall_paths.clear();
    *stream_running = false;
    pending = diff_to_batch_ops(registered_os_watches, desired, reinstall_paths);
  }

  let mut retained_fallback = false;
  let mut fallback_members: InternedPathMap<Vec<OsWatchId>> = InternedPathMap::default();

  while !pending.is_empty() {
    let total = pending.len();
    let path_ops: Vec<PathOp> = pending.iter().map(PlannedOp::to_path_op).collect();
    match ops_backend.update_paths(path_ops) {
      Ok(()) => {
        for op in &pending {
          apply_op_to_state(registered_os_watches, op);
          reinstall_paths.remove(&op.path);
        }
        *stream_running = !registered_os_watches.is_empty();
        return BatchOutcome::Done { retained_fallback };
      }
      Err(err) => {
        if !err.origin_present {
          // Every PathOp updated notify's internal watch map, but restarting
          // the FSEvents stream failed (`runloop` is now stopped).
          for op in &pending {
            apply_op_to_state(registered_os_watches, op);
          }
          *stream_running = false;
          let retryable = matches!(
            err.source.kind,
            ErrorKind::MaxFilesWatch | ErrorKind::WatchStartFailed
          );
          return BatchOutcome::StreamStartFailed {
            err: err.source,
            retryable,
          };
        }

        let applied_count = total.saturating_sub(err.remaining_len + 1);
        for op in &pending[..applied_count] {
          apply_op_to_state(registered_os_watches, op);
          reinstall_paths.remove(&op.path);
        }
        if applied_count > 0 {
          *stream_running = !registered_os_watches.is_empty();
        }
        let failed_op = pending[applied_count].clone();
        let mut remaining: Vec<PlannedOp> = pending.split_off(applied_count + 1);

        if matches!(err.source.kind, ErrorKind::MaxFilesWatch) {
          // Do not explode into NonRecursive fallbacks or desync registered watches
          // on MaxFilesWatch; let the caller tighten the plan and retry.
          return BatchOutcome::HitMaxFilesWatch { err: err.source };
        }

        match failed_op.kind {
          PlannedOpKind::Unwatch => {
            if matches!(err.source.kind, ErrorKind::WatchNotFound) {
              registered_os_watches.remove(&failed_op.path);
            } else {
              tracing::warn!(
                target: "rspack_watcher::event_source",
                path = ?failed_op.path,
                "failed to unwatch stale path on macOS: {:?}",
                err.source
              );
              retained_fallback = true;
            }
          }
          PlannedOpKind::Watch(RecursiveMode::Recursive) => {
            // Non-limit error on a merged recursive root (e.g. unreadable parent):
            // preserve any active covering/fallback watches and fall back to
            // watching uncovered members individually.
            let member_ids: &[OsWatchId] = desired
              .get(&failed_op.path)
              .map_or(&[], |(_, ids)| ids.as_slice());
            let root_gone = ops_backend.is_path_gone(&failed_op.path, &err.source);
            let mut keep_recursive: InternedPathSet = InternedPathSet::default();
            let mut keep_non_rec: InternedPathSet = InternedPathSet::default();
            let mut extra_watches: Vec<PlannedOp> = Vec::new();
            let mut scheduled: InternedPathSet = InternedPathSet::default();

            if *stream_running
              && !root_gone
              && let Some(covering) =
                covering_recursive_watch(registered_os_watches, &failed_op.path)
                  .filter(|c| !reinstall_paths.contains(c))
            {
              keep_recursive.insert(covering);
              retained_fallback = true;
            }
            if reinstall_paths.contains(&failed_op.path) {
              retained_fallback = true;
            }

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
              if *stream_running
                && let Some(covering) = covering_recursive_watch(registered_os_watches, target)
                  .filter(|c| !reinstall_paths.contains(c))
              {
                keep_recursive.insert(covering);
                retained_fallback = true;
                continue;
              }
              if *stream_running
                && registered_os_watches.get(target) == Some(&RecursiveMode::NonRecursive)
                && !reinstall_paths.contains(target)
              {
                keep_non_rec.insert(target.clone());
                retained_fallback = true;
                continue;
              }
              fallback_members.entry(target.clone()).or_default().push(id);
              if scheduled.insert(target.clone()) {
                extra_watches.push(PlannedOp {
                  path: target.clone(),
                  kind: PlannedOpKind::Watch(RecursiveMode::NonRecursive),
                });
              }
            }

            if !keep_recursive.is_empty() || !keep_non_rec.is_empty() {
              remaining.retain(|op| {
                if keep_recursive.contains(&op.path)
                  && matches!(
                    op.kind,
                    PlannedOpKind::Unwatch | PlannedOpKind::Watch(RecursiveMode::NonRecursive)
                  )
                {
                  return false;
                }
                !(op.kind == PlannedOpKind::Unwatch && keep_non_rec.contains(&op.path))
              });
            }

            // Run genuinely stale unwatches before `extra_watches` so they free
            // FSEvents root slots before installing fallback watches, while
            // keeping covering unwatches and unwatches subsumed by another
            // pending Recursive watch after their replacements.
            let can_unwatch_early = |unwatch_path: &InternedPath| {
              let covers_pending_watch = registered_os_watches.get(unwatch_path)
                == Some(&RecursiveMode::Recursive)
                && extra_watches.iter().chain(remaining.iter()).any(|w| {
                  matches!(w.kind, PlannedOpKind::Watch(_))
                    && (w.path == *unwatch_path
                      || w.path.as_path().starts_with(unwatch_path.as_path()))
                });
              let subsumed_by_pending_rec = remaining.iter().any(|w| {
                w.kind == PlannedOpKind::Watch(RecursiveMode::Recursive)
                  && (*unwatch_path == w.path
                    || unwatch_path.as_path().starts_with(w.path.as_path()))
              });
              !covers_pending_watch && !subsumed_by_pending_rec
            };
            let mut ordered = Vec::with_capacity(extra_watches.len() + remaining.len());
            let mut deferred = Vec::with_capacity(remaining.len());
            for op in &remaining {
              if op.kind == PlannedOpKind::Unwatch && can_unwatch_early(&op.path) {
                ordered.push(op.clone());
              } else {
                deferred.push(op.clone());
              }
            }
            ordered.extend(extra_watches);
            ordered.extend(deferred);
            remaining = ordered;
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

            let covering = (*stream_running)
              .then(|| covering_recursive_watch(registered_os_watches, &failed_op.path))
              .flatten()
              .filter(|c| !reinstall_paths.contains(c));
            if reinstall_paths.contains(&failed_op.path) {
              retained_fallback = true;
            }
            let mut keep_covering = false;

            for &id in member_ids {
              let Some(entry) = watches.get(id) else {
                continue;
              };
              let gone = ops_backend.is_dir_gone(entry, &err.source);
              if !gone && covering.is_some() {
                keep_covering = true;
                retained_fallback = true;
              } else {
                on_watch_error(entry, &err.source, gone);
              }
            }

            if keep_covering && let Some(covering) = covering {
              remaining.retain(|op| {
                !(op.path == covering
                  && matches!(
                    op.kind,
                    PlannedOpKind::Unwatch | PlannedOpKind::Watch(RecursiveMode::NonRecursive)
                  ))
              });
            }
          }
        }

        pending = remaining;
      }
    }
  }

  BatchOutcome::Done { retained_fallback }
}

/// Applies the macOS watch plan with automatic tightening on `MaxFilesWatch` /
/// `WatchStartFailed`, keeping `registered_os_watches` distinct from whether
/// an FSEvents stream is actually running (`stream_running`).
pub(crate) fn flush_macos_plan<O: MacosBatchOps, F>(
  state: &mut MacosWatchState,
  reinstall_paths: &mut InternedPathSet,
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
  let mut last_failed: Option<(InternedPathMap<RecursiveMode>, notify::Error)> = None;
  let empty_active = InternedPathMap::default();
  loop {
    let active_for_plan = if state.stream_running {
      &state.registered_os_watches
    } else {
      &empty_active
    };
    let desired = plan_macos_watches(
      watches,
      active_for_plan,
      *effective_limit,
      force_reduce,
      &mut is_symlink,
    );
    if let Some((prev_shape, prev_err)) = &last_failed
      && desired_shape_matches(prev_shape, &desired)
    {
      // Tightening `effective_limit` could not shrink `desired` any further
      // (e.g. irreducible roots). Stop retrying and report the failure.
      report_uncovered_entries(state, watches, ops_backend, prev_err, &mut on_watch_error);
      return true;
    }

    match execute_macos_batch(
      state,
      &desired,
      reinstall_paths,
      watches,
      ops_backend,
      &mut on_watch_error,
    ) {
      BatchOutcome::Done { retained_fallback } => return retained_fallback,
      BatchOutcome::StreamStartFailed {
        err,
        retryable: false,
      } => {
        report_uncovered_entries(state, watches, ops_backend, &err, &mut on_watch_error);
        return true;
      }
      BatchOutcome::HitMaxFilesWatch { err }
      | BatchOutcome::StreamStartFailed {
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
/// default limit (20) and 10% hysteresis, and automatically tightens the plan on
/// `ErrorKind::MaxFilesWatch`.
pub(crate) struct MacosEventSource {
  watcher: Option<RecommendedWatcher>,
  sink: EventSink,
  router: Arc<Mutex<RouterState>>,
  watches: SlotMap<OsWatchId, NativeWatchEntry>,
  watch_limit: usize,
  effective_limit: usize,
  plan_dirty: bool,
  watch_state: MacosWatchState,
  reinstall_paths: InternedPathSet,
  stream_failed_previously: bool,
  #[cfg(feature = "testing")]
  covered_by_recursive: FxHashSet<OsWatchId>,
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
      watch_state: MacosWatchState::default(),
      reinstall_paths: InternedPathSet::default(),
      stream_failed_previously: false,
      #[cfg(feature = "testing")]
      covered_by_recursive: FxHashSet::default(),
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
    self.reinstall_paths.insert(watch_path);
    if logical_path != canonical_path {
      self.reinstall_paths.insert(logical_path);
    }
    self.plan_dirty = true;
  }

  #[cfg(feature = "testing")]
  fn is_covered_by_recursive(&self, id: OsWatchId) -> bool {
    self.covered_by_recursive.contains(&id)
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
      #[cfg(feature = "testing")]
      self.covered_by_recursive.clear();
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
    let pending_reinstalls = self.reinstall_paths.clone();
    let retained_fallback = flush_macos_plan(
      &mut self.watch_state,
      &mut self.reinstall_paths,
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
      let reinstalled: InternedPathSet = pending_reinstalls
        .into_iter()
        .filter(|path| !self.reinstall_paths.contains(path))
        .collect();
      let transitioned = collect_transitioned_dirs(
        &before_coverage,
        &self.watches,
        &self.watch_state.registered_os_watches,
        &reinstalled,
      );
      if !transitioned.is_empty() {
        (self.sink)(OsEvent::RescanDirs(transitioned));
      }
    }
    #[cfg(feature = "testing")]
    {
      self.covered_by_recursive.clear();
      if self.watch_state.stream_running {
        for (id, entry) in &self.watches {
          if covering_recursive_watch(&self.watch_state.registered_os_watches, &entry.watch_path)
            .is_some()
          {
            self.covered_by_recursive.insert(id);
          }
        }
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
    self.effective_limit = self.watch_limit;
    self.watch_state.registered_os_watches.clear();
    self.reinstall_paths.clear();
    self.watch_state.stream_running = false;
    self.stream_failed_previously = false;
    #[cfg(feature = "testing")]
    self.covered_by_recursive.clear();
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
