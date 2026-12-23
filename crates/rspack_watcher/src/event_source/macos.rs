#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::sync::{Arc, Mutex};

use notify::{ErrorKind, PathOp, RecommendedWatcher, RecursiveMode, Watcher};
use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
#[cfg(feature = "testing")]
use rspack_util::fx_hash::FxHashSet;
use slotmap::SlotMap;
use smallvec::SmallVec;

use super::{
  EventSink, OsEvent, WatchEventSource,
  common::{
    NativeWatchEntry, RouterState, canonical_dir_key, create_recommended_watcher, is_symlink_dir,
    os_watch_path,
  },
  macos_plan::{PlannedOp, PlannedOpKind, diff_to_batch_ops, plan_macos_watches},
  watch_plan::{covering_recursive_watch, is_notify_dir_gone, is_notify_path_gone},
};
use crate::{
  graph::{DirId, OsWatchId},
  paths::{normalize_dir_path, owner_path},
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

fn report_uncovered_entries<O: MacosBatchOps>(
  stream_running: bool,
  registered_os_watches: &InternedPathMap<RecursiveMode>,
  watches: &SlotMap<OsWatchId, NativeWatchEntry>,
  ops_backend: &O,
  err: &notify::Error,
  on_watch_error: &mut impl FnMut(&NativeWatchEntry, &notify::Error, bool),
) {
  for entry in watches.values() {
    let covered = stream_running
      && (registered_os_watches.contains_key(&entry.watch_path)
        || covering_recursive_watch(registered_os_watches, &entry.watch_path).is_some());
    if !covered {
      let gone = ops_backend.is_dir_gone(entry, err);
      on_watch_error(entry, err, gone);
    }
  }
}

pub(crate) fn execute_macos_batch<O: MacosBatchOps>(
  registered_os_watches: &mut InternedPathMap<RecursiveMode>,
  stream_running: &mut bool,
  desired: &InternedPathMap<(RecursiveMode, Vec<OsWatchId>)>,
  watches: &SlotMap<OsWatchId, NativeWatchEntry>,
  ops_backend: &mut O,
  on_watch_error: &mut impl FnMut(&NativeWatchEntry, &notify::Error, bool),
) -> BatchOutcome {
  if !*stream_running && !registered_os_watches.is_empty() {
    // The previous stream failed to start while leaving registrations in
    // notify's internal map. Rebuild the watcher so the retry starts from a
    // clean state and forces a fresh FSEvents stream start.
    ops_backend.reset_watcher();
    registered_os_watches.clear();
  }
  let mut pending = diff_to_batch_ops(registered_os_watches, desired);

  let mut retained_fallback = false;
  let mut fallback_members: InternedPathMap<Vec<OsWatchId>> = InternedPathMap::default();

  while !pending.is_empty() {
    let total = pending.len();
    let path_ops: Vec<PathOp> = pending.iter().map(PlannedOp::to_path_op).collect();
    match ops_backend.update_paths(path_ops) {
      Ok(()) => {
        for op in &pending {
          apply_op_to_state(registered_os_watches, op);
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
            // watching uncovered members (or auxiliary parents) individually.
            let member_ids: &[OsWatchId] = desired
              .get(&failed_op.path)
              .map_or(&[], |(_, ids)| ids.as_slice());
            let mut keep_recursive: InternedPathSet = InternedPathSet::default();
            let mut keep_non_rec: InternedPathSet = InternedPathSet::default();
            let mut extra_watches: Vec<PlannedOp> = Vec::new();
            let mut scheduled: InternedPathSet = InternedPathSet::default();

            if *stream_running
              && !ops_backend.is_path_gone(&failed_op.path, &err.source)
              && let Some(covering) =
                covering_recursive_watch(registered_os_watches, &failed_op.path)
            {
              keep_recursive.insert(covering);
              retained_fallback = true;
            }

            for &id in member_ids {
              let Some(entry) = watches.get(id) else {
                continue;
              };
              let target = &entry.watch_path;
              if target == &failed_op.path && ops_backend.is_dir_gone(entry, &err.source) {
                on_watch_error(entry, &err.source, true);
                continue;
              }
              if *stream_running
                && let Some(covering) = covering_recursive_watch(registered_os_watches, target)
              {
                keep_recursive.insert(covering);
                retained_fallback = true;
                continue;
              }
              if *stream_running
                && registered_os_watches.get(target) == Some(&RecursiveMode::NonRecursive)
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

            if member_ids.is_empty() && keep_recursive.is_empty() {
              let mut aux_parents: Vec<InternedPath> = Vec::new();
              for entry in watches.values() {
                for parent in &entry.parent_watches {
                  if !(parent == &failed_op.path
                    || parent.as_path().starts_with(failed_op.path.as_path()))
                  {
                    continue;
                  }
                  if *stream_running
                    && let Some(covering) = covering_recursive_watch(registered_os_watches, parent)
                  {
                    keep_recursive.insert(covering);
                    retained_fallback = true;
                    continue;
                  }
                  if *stream_running
                    && registered_os_watches.get(parent) == Some(&RecursiveMode::NonRecursive)
                  {
                    keep_non_rec.insert(parent.clone());
                    retained_fallback = true;
                    continue;
                  }
                  if !desired.contains_key(parent) && scheduled.insert(parent.clone()) {
                    aux_parents.push(parent.clone());
                  }
                }
              }
              aux_parents.sort_by(|a, b| a.as_str().cmp(b.as_str()));
              for parent in aux_parents {
                extra_watches.push(PlannedOp {
                  path: parent,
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
            extra_watches.extend(remaining);
            remaining = extra_watches;
          }
          PlannedOpKind::Watch(RecursiveMode::NonRecursive) => {
            let member_ids: &[OsWatchId] = desired
              .get(&failed_op.path)
              .map(|(_, ids)| ids.as_slice())
              .filter(|ids| !ids.is_empty())
              .or_else(|| fallback_members.get(&failed_op.path).map(Vec::as_slice))
              .unwrap_or(&[]);

            let covering = (*stream_running)
              .then(|| covering_recursive_watch(registered_os_watches, &failed_op.path))
              .flatten();
            let mut keep_covering = false;

            if member_ids.is_empty() {
              // Auxiliary parent watch: keep any covering Recursive ancestor on
              // transient failure without emitting DirError.
              if covering.is_some() && !ops_backend.is_path_gone(&failed_op.path, &err.source) {
                keep_covering = true;
                retained_fallback = true;
              }
            } else {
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
  registered_os_watches: &mut InternedPathMap<RecursiveMode>,
  stream_running: &mut bool,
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
    let active_for_plan = if *stream_running {
      &*registered_os_watches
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
      report_uncovered_entries(
        *stream_running,
        registered_os_watches,
        watches,
        ops_backend,
        prev_err,
        &mut on_watch_error,
      );
      return true;
    }

    match execute_macos_batch(
      registered_os_watches,
      stream_running,
      &desired,
      watches,
      ops_backend,
      &mut on_watch_error,
    ) {
      BatchOutcome::Done { retained_fallback } => return retained_fallback,
      BatchOutcome::StreamStartFailed {
        err,
        retryable: false,
      } => {
        report_uncovered_entries(
          *stream_running,
          registered_os_watches,
          watches,
          ops_backend,
          &err,
          &mut on_watch_error,
        );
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
        report_uncovered_entries(
          *stream_running,
          registered_os_watches,
          watches,
          ops_backend,
          &err,
          &mut on_watch_error,
        );
        return true;
      }
    }
  }
}

/// macOS native watch adapter backed by FSEvents (`notify::RecommendedWatcher`).
///
/// Batches plan transitions through `Watcher::update_paths` (one stream rebuild
/// per flush), folds excess paths via `reduce_plan` with a watchpack-aligned
/// default limit (20) and 10% hysteresis, keeps `parent_watches` inside the
/// budget, and automatically tightens the plan on `ErrorKind::MaxFilesWatch`.
pub(crate) struct MacosEventSource {
  watcher: Option<RecommendedWatcher>,
  sink: EventSink,
  router: Arc<Mutex<RouterState>>,
  watches: SlotMap<OsWatchId, NativeWatchEntry>,
  watch_limit: usize,
  effective_limit: usize,
  plan_dirty: bool,
  registered_os_watches: InternedPathMap<RecursiveMode>,
  stream_running: bool,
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
      registered_os_watches: InternedPathMap::default(),
      stream_running: false,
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
    let mut parent_watches = SmallVec::new();
    if let Some(p_canon) = owner_path(&canonical_path)
      && p_canon != canonical_path
    {
      parent_watches.push(p_canon);
    }
    if let Some(p_log) = owner_path(&logical_path)
      && p_log != logical_path
    {
      let p_log_key = canonical_dir_key(&p_log);
      if !parent_watches.contains(&p_log_key) {
        parent_watches.push(p_log_key);
      }
    }
    let id = self.watches.insert(NativeWatchEntry {
      dir_id,
      logical_path,
      canonical_path,
      watch_path,
      parent_watches,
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

    let mut errors: Vec<(DirId, rspack_error::Error)> = Vec::new();
    let sink = &self.sink;

    struct NotifyMacosOps<'a> {
      watcher: &'a mut RecommendedWatcher,
      router: Arc<Mutex<RouterState>>,
      sink: EventSink,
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
      fn reset_watcher(&mut self) {
        *self.watcher =
          create_recommended_watcher(Arc::clone(&self.router), Arc::clone(&self.sink));
      }
    }

    let mut ops = NotifyMacosOps {
      watcher: &mut watcher,
      router: Arc::clone(&self.router),
      sink: Arc::clone(&self.sink),
    };
    let retained_fallback = flush_macos_plan(
      &mut self.registered_os_watches,
      &mut self.stream_running,
      &self.watches,
      &mut self.effective_limit,
      &mut ops,
      is_symlink_dir,
      |entry, err, gone| {
        (sink)(OsEvent::DirError {
          dir_id: entry.dir_id,
          gone,
        });
        errors.push((entry.dir_id, rspack_error::error!(err.to_string())));
      },
    );
    if retained_fallback {
      self.plan_dirty = true;
    }

    self.watcher = Some(watcher);
    #[cfg(feature = "testing")]
    {
      self.covered_by_recursive.clear();
      if self.stream_running {
        for (id, entry) in &self.watches {
          if covering_recursive_watch(&self.registered_os_watches, &entry.watch_path).is_some() {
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
    self.registered_os_watches.clear();
    self.stream_running = false;
    #[cfg(feature = "testing")]
    self.covered_by_recursive.clear();
    self.watches.clear();
    self.router.lock().expect("router lock poisoned").clear();
    self.watcher.take();
  }

  #[cfg(feature = "testing")]
  fn watched_paths(&self) -> Vec<InternedPath> {
    if self.stream_running {
      self.registered_os_watches.keys().cloned().collect()
    } else {
      Vec::new()
    }
  }
}
