#![cfg_attr(not(any(target_os = "macos", feature = "testing")), allow(dead_code))]

use std::sync::{Arc, Mutex};

use notify::{ErrorKind, PathOp, RecommendedWatcher, RecursiveMode, UpdatePathsError, Watcher};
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
  reduce_plan::{PlannedWatch, reduce_plan},
  watch_plan::{covering_recursive_watch, is_notify_dir_gone},
};
use crate::{
  graph::{DirId, OsWatchId},
  paths::{normalize_dir_path, os_dir_path, owner_path},
};

/// Matches watchpack's macOS `watcherLimit` (20) and stays within notify 9's
/// process-wide FSEvents path budget (`floor(soft RLIMIT_NOFILE / 12) = 21` at
/// macOS's default soft descriptor limit of 256).
pub(crate) const DEFAULT_MACOS_WATCH_LIMIT: usize = 20;

fn hysteresis_target(limit: usize) -> usize {
  if limit >= 10 {
    (limit * 9) / 10
  } else {
    limit.max(1)
  }
}

fn has_symlink_between<F>(
  root: &InternedPath,
  descendant: &InternedPath,
  is_symlink: &mut F,
) -> bool
where
  F: FnMut(&InternedPath) -> bool,
{
  if root == descendant {
    return false;
  }
  for ancestor in descendant.as_path().ancestors() {
    let norm = normalize_dir_path(&InternedPath::from(ancestor));
    if norm == *root {
      break;
    }
    if is_symlink(&norm) {
      return true;
    }
  }
  false
}

fn is_covered_by_recursive_roots(recursive_roots: &[InternedPath], path: &InternedPath) -> bool {
  recursive_roots
    .iter()
    .any(|root| path == root || path.as_path().starts_with(root.as_path()))
}

fn collect_uncovered_parents(
  desired: &InternedPathMap<(RecursiveMode, Vec<OsWatchId>)>,
  watches: &SlotMap<OsWatchId, NativeWatchEntry>,
) -> Vec<InternedPath> {
  let rec_roots: Vec<InternedPath> = desired
    .iter()
    .filter_map(|(path, (mode, _))| (*mode == RecursiveMode::Recursive).then_some(path.clone()))
    .collect();

  let mut parents: Vec<InternedPath> = Vec::new();
  let mut seen: InternedPathSet = InternedPathSet::default();
  let mut sorted_keys: Vec<&InternedPath> = desired.keys().collect();
  sorted_keys.sort_by(|a, b| a.as_str().cmp(b.as_str()));

  for path in sorted_keys {
    let (mode, member_ids) = &desired[path];
    if *mode == RecursiveMode::Recursive {
      if let Some(p_root) = owner_path(path)
        && &p_root != path
        && !desired.contains_key(&p_root)
        && !is_covered_by_recursive_roots(&rec_roots, &p_root)
        && seen.insert(p_root.clone())
      {
        parents.push(p_root);
      }
    } else {
      for id in member_ids {
        if let Some(entry) = watches.get(*id) {
          for parent in &entry.parent_watches {
            if !desired.contains_key(parent)
              && !is_covered_by_recursive_roots(&rec_roots, parent)
              && seen.insert(parent.clone())
            {
              parents.push(parent.clone());
            }
          }
        }
      }
    }
  }
  parents
}

/// Computes the desired macOS FSEvents watch map within `limit` stream roots:
///
/// 1. Fast path (`!force_reduce`): keeps existing `Recursive` roots covering
///    2+ distinct watched directories (watchpack alignment: no thrashing or
///    risky unfolds), narrows 1-member `Recursive` roots to `NonRecursive`
///    (zero net root increase), drops 0-member roots, and attaches new dirs as
///    `NonRecursive` if total roots including `parent_watches` stay `<= limit`.
/// 2. Reduction path: folds via `reduce_plan` with a 10% hysteresis buffer
///    (`limit * 0.9` for `limit >= 10`). If adding `parent_watches` would push
///    total roots over `limit`, `parent_watches` are folded inside `reduce_plan`
///    and remaining optional parents are capped to `limit`.
pub(crate) fn plan_macos_watches<F>(
  watches: &SlotMap<OsWatchId, NativeWatchEntry>,
  active_os_watches: &InternedPathMap<RecursiveMode>,
  limit: usize,
  force_reduce: bool,
  mut is_symlink: F,
) -> InternedPathMap<(RecursiveMode, Vec<OsWatchId>)>
where
  F: FnMut(&InternedPath) -> bool,
{
  let limit = limit.max(1);
  let mut by_watch_path: InternedPathMap<Vec<OsWatchId>> = InternedPathMap::default();
  for (id, entry) in watches {
    by_watch_path
      .entry(entry.watch_path.clone())
      .or_default()
      .push(id);
  }
  if by_watch_path.is_empty() {
    return InternedPathMap::default();
  }

  // Fast / incremental path: preserve active recursive coverage when it fits.
  if !force_reduce {
    let mut active_recursive: Vec<InternedPath> = active_os_watches
      .iter()
      .filter_map(|(path, mode)| (*mode == RecursiveMode::Recursive).then_some(path.clone()))
      .collect();
    active_recursive.sort_by_key(|p| p.as_str().len());

    let mut covered_by: InternedPathMap<Vec<(InternedPath, Vec<OsWatchId>)>> =
      InternedPathMap::default();
    let mut uncovered: Vec<(InternedPath, Vec<OsWatchId>)> = Vec::new();

    for (watch_path, ids) in &by_watch_path {
      let covering = active_recursive.iter().find(|rec| {
        (watch_path == *rec || watch_path.as_path().starts_with(rec.as_path()))
          && !has_symlink_between(rec, watch_path, &mut is_symlink)
      });
      if let Some(rec) = covering {
        covered_by
          .entry(rec.clone())
          .or_default()
          .push((watch_path.clone(), ids.clone()));
      } else {
        uncovered.push((watch_path.clone(), ids.clone()));
      }
    }

    let mut desired: InternedPathMap<(RecursiveMode, Vec<OsWatchId>)> = InternedPathMap::default();
    for (rec_root, members) in covered_by {
      if members.len() >= 2 {
        let ids: Vec<OsWatchId> = members.into_iter().flat_map(|(_, ids)| ids).collect();
        desired.insert(rec_root, (RecursiveMode::Recursive, ids));
      } else if let Some((only_path, ids)) = members.into_iter().next() {
        // Narrow 1-member recursive root to NonRecursive: 1 root -> 1 root (0 net increase).
        desired.insert(only_path, (RecursiveMode::NonRecursive, ids));
      }
    }
    for (watch_path, ids) in uncovered {
      desired.insert(watch_path, (RecursiveMode::NonRecursive, ids));
    }

    let parents = collect_uncovered_parents(&desired, watches);
    if desired.len() + parents.len() <= limit {
      for parent in parents {
        desired.insert(parent, (RecursiveMode::NonRecursive, Vec::new()));
      }
      return desired;
    }
  }

  // Reduction path: fold via `reduce_plan` with 10% hysteresis buffer.
  let target = if force_reduce {
    limit
  } else {
    hysteresis_target(limit)
  };
  let mut desired = build_reduced_desired(&by_watch_path, target, &mut is_symlink);
  let parents = collect_uncovered_parents(&desired, watches);
  if desired.len() + parents.len() <= limit {
    for parent in parents {
      desired.insert(parent, (RecursiveMode::NonRecursive, Vec::new()));
    }
    return desired;
  }

  // Including parent watches would exceed `limit`: fold them together inside
  // `reduce_plan` (e.g. `/p_i` + `/p_i/d_i` -> `/p_i (Recursive)`), then only
  // add remaining auxiliary parents up to `limit`.
  let mut combined = by_watch_path;
  for parent in parents {
    combined.entry(parent).or_default();
  }
  let mut desired = build_reduced_desired(&combined, target, &mut is_symlink);
  if desired.len() < limit {
    let remaining_parents = collect_uncovered_parents(&desired, watches);
    for parent in remaining_parents {
      if desired.len() >= limit {
        break;
      }
      desired.insert(parent, (RecursiveMode::NonRecursive, Vec::new()));
    }
  }
  desired
}

fn build_reduced_desired<F>(
  input: &InternedPathMap<Vec<OsWatchId>>,
  target: usize,
  is_symlink: &mut F,
) -> InternedPathMap<(RecursiveMode, Vec<OsWatchId>)>
where
  F: FnMut(&InternedPath) -> bool,
{
  let planned = reduce_plan(
    input.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
    target,
    is_symlink,
  );
  let mut desired: InternedPathMap<(RecursiveMode, Vec<OsWatchId>)> = InternedPathMap::default();
  for PlannedWatch {
    root,
    recursive,
    items,
  } in planned
  {
    let mode = if recursive {
      RecursiveMode::Recursive
    } else {
      RecursiveMode::NonRecursive
    };
    let entry = desired.entry(root).or_insert((mode, Vec::new()));
    if recursive {
      entry.0 = RecursiveMode::Recursive;
    }
    for (id, _) in items {
      entry.1.push(id);
    }
  }
  desired
}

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
      PlannedOpKind::Unwatch => PathOp::unwatch(std_path),
    }
  }
}

fn diff_to_batch_ops(
  active_os_watches: &InternedPathMap<RecursiveMode>,
  desired: &InternedPathMap<(RecursiveMode, Vec<OsWatchId>)>,
) -> Vec<PlannedOp> {
  // Split new/upgraded Recursive watches into those that subsume at least one
  // active watch (delta <= 0, run first) and brand-new ones (delta = +1, run
  // after stale unwatches free root slots).
  let mut shrinking_rec: Vec<(usize, InternedPath)> = Vec::new();
  let mut growing_rec: Vec<InternedPath> = Vec::new();
  for (path, (mode, _)) in desired {
    if *mode == RecursiveMode::Recursive
      && active_os_watches.get(path) != Some(&RecursiveMode::Recursive)
    {
      let subsumed = active_os_watches
        .keys()
        .filter(|active| *active == path || active.as_path().starts_with(path.as_path()))
        .count();
      if subsumed > 0 {
        shrinking_rec.push((subsumed, path.clone()));
      } else {
        growing_rec.push(path.clone());
      }
    }
  }
  shrinking_rec.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.as_str().cmp(b.1.as_str())));
  growing_rec.sort_by(|a, b| a.as_str().cmp(b.as_str()));

  // Phase 2: Unwatch stale paths (NonRecursive first, then Recursive) to free
  // FSEvents root slots before installing any root-increasing watches.
  let mut stale_non_rec: Vec<InternedPath> = Vec::new();
  let mut stale_rec: Vec<InternedPath> = Vec::new();
  for (path, mode) in active_os_watches {
    if !desired.contains_key(path) {
      if *mode == RecursiveMode::Recursive {
        stale_rec.push(path.clone());
      } else {
        stale_non_rec.push(path.clone());
      }
    }
  }
  stale_non_rec.sort_by(|a, b| a.as_str().cmp(b.as_str()));
  stale_rec.sort_by(|a, b| a.as_str().cmp(b.as_str()));

  // Phase 4: Install/downgrade NonRecursive watches.
  let mut non_rec_watches: Vec<InternedPath> = desired
    .iter()
    .filter_map(|(path, (mode, _))| {
      (*mode == RecursiveMode::NonRecursive
        && active_os_watches.get(path) != Some(&RecursiveMode::NonRecursive))
      .then_some(path.clone())
    })
    .collect();
  non_rec_watches.sort_by(|a, b| a.as_str().cmp(b.as_str()));

  let mut ops = Vec::with_capacity(
    shrinking_rec.len()
      + stale_non_rec.len()
      + stale_rec.len()
      + growing_rec.len()
      + non_rec_watches.len(),
  );
  for (_, path) in shrinking_rec {
    ops.push(PlannedOp {
      path,
      kind: PlannedOpKind::Watch(RecursiveMode::Recursive),
    });
  }
  for path in stale_non_rec.into_iter().chain(stale_rec) {
    ops.push(PlannedOp {
      path,
      kind: PlannedOpKind::Unwatch,
    });
  }
  for path in growing_rec {
    ops.push(PlannedOp {
      path,
      kind: PlannedOpKind::Watch(RecursiveMode::Recursive),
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

fn apply_op_to_state(active_os_watches: &mut InternedPathMap<RecursiveMode>, op: &PlannedOp) {
  match op.kind {
    PlannedOpKind::Watch(mode) => {
      active_os_watches.insert(op.path.clone(), mode);
    }
    PlannedOpKind::Unwatch => {
      active_os_watches.remove(&op.path);
    }
  }
}

pub(crate) trait MacosBatchOps {
  fn update_paths(&mut self, ops: Vec<PathOp>) -> Result<(), Box<UpdatePathsError>>;
  fn is_dir_gone(&self, entry: &NativeWatchEntry, err: &notify::Error) -> bool;
}

#[derive(Debug)]
enum BatchOutcome {
  Done { retained_fallback: bool },
  HitMaxFilesWatch { err: notify::Error },
}

fn execute_macos_batch<O: MacosBatchOps>(
  active_os_watches: &mut InternedPathMap<RecursiveMode>,
  desired: &InternedPathMap<(RecursiveMode, Vec<OsWatchId>)>,
  watches: &SlotMap<OsWatchId, NativeWatchEntry>,
  ops_backend: &mut O,
  on_watch_error: &mut impl FnMut(&NativeWatchEntry, &notify::Error, bool),
) -> BatchOutcome {
  let mut pending = diff_to_batch_ops(active_os_watches, desired);
  let mut retained_fallback = false;
  let mut fallback_members: InternedPathMap<Vec<OsWatchId>> = InternedPathMap::default();

  while !pending.is_empty() {
    let total = pending.len();
    let path_ops: Vec<PathOp> = pending.iter().map(PlannedOp::to_path_op).collect();
    match ops_backend.update_paths(path_ops) {
      Ok(()) => {
        for op in &pending {
          apply_op_to_state(active_os_watches, op);
        }
        return BatchOutcome::Done { retained_fallback };
      }
      Err(err) => {
        if err.origin.is_none() {
          // Every PathOp updated notify's watch map; restarting the stream failed
          // (e.g. WatchStartFailed > 4096 paths or MaxFilesWatch).
          for op in &pending {
            apply_op_to_state(active_os_watches, op);
          }
          if matches!(
            err.source.kind,
            ErrorKind::MaxFilesWatch | ErrorKind::WatchStartFailed
          ) {
            return BatchOutcome::HitMaxFilesWatch { err: err.source };
          }
          return BatchOutcome::Done {
            retained_fallback: true,
          };
        }

        let applied_count = total.saturating_sub(err.remaining.len() + 1);
        for op in &pending[..applied_count] {
          apply_op_to_state(active_os_watches, op);
        }
        let failed_op = pending[applied_count].clone();
        let mut remaining: Vec<PlannedOp> = pending.split_off(applied_count + 1);

        if matches!(err.source.kind, ErrorKind::MaxFilesWatch) {
          // Do not explode into NonRecursive fallbacks or desync active_os_watches
          // on MaxFilesWatch; let the caller tighten the plan and retry.
          return BatchOutcome::HitMaxFilesWatch { err: err.source };
        }

        match failed_op.kind {
          PlannedOpKind::Unwatch => {
            if matches!(err.source.kind, ErrorKind::WatchNotFound) {
              active_os_watches.remove(&failed_op.path);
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
            // fall back to watching its member directories individually.
            let member_ids: &[OsWatchId] = desired
              .get(&failed_op.path)
              .map_or(&[], |(_, ids)| ids.as_slice());
            let mut keep_paths: InternedPathSet = InternedPathSet::default();
            let mut extra_watches: Vec<PlannedOp> = Vec::new();
            let mut scheduled: InternedPathSet = InternedPathSet::default();

            for &id in member_ids {
              let Some(entry) = watches.get(id) else {
                continue;
              };
              let target = &entry.watch_path;
              if target == &failed_op.path && ops_backend.is_dir_gone(entry, &err.source) {
                on_watch_error(entry, &err.source, true);
                continue;
              }
              if let Some(covering) = covering_recursive_watch(active_os_watches, target) {
                keep_paths.insert(covering);
                continue;
              }
              if active_os_watches.get(target) == Some(&RecursiveMode::NonRecursive) {
                keep_paths.insert(target.clone());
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

            if !keep_paths.is_empty() {
              remaining
                .retain(|op| !(op.kind == PlannedOpKind::Unwatch && keep_paths.contains(&op.path)));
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
            // Empty `member_ids` means an auxiliary parent watch; ignore failures.
            let mut keep_covering: Option<InternedPath> = None;
            for &id in member_ids {
              let Some(entry) = watches.get(id) else {
                continue;
              };
              let gone = ops_backend.is_dir_gone(entry, &err.source);
              if !gone
                && let Some(covering) =
                  covering_recursive_watch(active_os_watches, &entry.watch_path)
              {
                keep_covering = Some(covering);
                retained_fallback = true;
              } else {
                on_watch_error(entry, &err.source, gone);
              }
            }
            if let Some(covering) = keep_covering {
              remaining.retain(|op| !(op.kind == PlannedOpKind::Unwatch && op.path == covering));
            }
          }
        }

        pending = remaining;
      }
    }
  }

  BatchOutcome::Done { retained_fallback }
}

/// Applies the macOS watch plan with automatic tightening on `MaxFilesWatch`.
pub(crate) fn flush_macos_plan<O: MacosBatchOps, F>(
  active_os_watches: &mut InternedPathMap<RecursiveMode>,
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
  loop {
    let desired = plan_macos_watches(
      watches,
      active_os_watches,
      *effective_limit,
      force_reduce,
      &mut is_symlink,
    );
    match execute_macos_batch(
      active_os_watches,
      &desired,
      watches,
      ops_backend,
      &mut on_watch_error,
    ) {
      BatchOutcome::Done { retained_fallback } => return retained_fallback,
      BatchOutcome::HitMaxFilesWatch { err } => {
        let target_cap = (*effective_limit).min(desired.len());
        if target_cap > 1 {
          *effective_limit = (target_cap / 2).max(1);
          force_reduce = true;
          continue;
        }
        // Already at minimum possible limit (1 root); report errors for any
        // watched entries that are not covered by an active watch.
        for entry in watches.values() {
          let covered = active_os_watches.contains_key(&entry.watch_path)
            || covering_recursive_watch(active_os_watches, &entry.watch_path).is_some();
          if !covered {
            let gone = ops_backend.is_dir_gone(entry, &err);
            on_watch_error(entry, &err, gone);
          }
        }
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
  active_os_watches: InternedPathMap<RecursiveMode>,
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
      active_os_watches: InternedPathMap::default(),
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

    struct NotifyMacosOps<'a>(&'a mut RecommendedWatcher);
    impl MacosBatchOps for NotifyMacosOps<'_> {
      fn update_paths(&mut self, ops: Vec<PathOp>) -> Result<(), Box<UpdatePathsError>> {
        self.0.update_paths(ops).map_err(Box::new)
      }
      fn is_dir_gone(&self, entry: &NativeWatchEntry, err: &notify::Error) -> bool {
        is_notify_dir_gone(entry, err)
      }
    }

    let mut ops = NotifyMacosOps(&mut watcher);
    let retained_fallback = flush_macos_plan(
      &mut self.active_os_watches,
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
      for (id, entry) in &self.watches {
        if covering_recursive_watch(&self.active_os_watches, &entry.watch_path).is_some() {
          self.covered_by_recursive.insert(id);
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
    self.active_os_watches.clear();
    #[cfg(feature = "testing")]
    self.covered_by_recursive.clear();
    self.watches.clear();
    self
      .router
      .lock()
      .expect("router lock poisoned")
      .canonical_to_dirs
      .clear();
    self.watcher.take();
  }

  #[cfg(feature = "testing")]
  fn watched_paths(&self) -> Vec<InternedPath> {
    self.active_os_watches.keys().cloned().collect()
  }
}
