#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::sync::{Arc, Mutex};

use notify::{ErrorKind, PathOp, RecommendedWatcher, RecursiveMode, Watcher};
use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
use slotmap::SlotMap;

use super::{
  EventSink, OsEvent, WatchEventSource, WatchPlanError,
  common::{
    NativeWatchEntry, RouterState, canonical_dir_key, create_recommended_watcher,
    format_watcher_init_error, is_notify_dir_gone, is_notify_path_gone, is_symlink_dir,
    os_watch_path,
  },
  watch_plan::{
    collect_transitioned_dirs, covering_recursive_watch, group_watches_by_path,
    has_symlink_between, path_matches_invalidated, snapshot_watch_coverage,
  },
};
use crate::{
  graph::{DirId, OsWatchId},
  paths::{normalize_dir_path, os_dir_path},
};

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

/// Returns the top-level directory bucket under `/` (e.g. `/Users`, `/private`),
/// or `None` for `/` itself so filesystem root `/` is never promoted to `Recursive`.
fn top_level_bucket(path: &InternedPath) -> Option<InternedPath> {
  let rest = path.as_str().strip_prefix('/')?;
  let first = rest.split('/').next()?;
  if first.is_empty() {
    None
  } else {
    Some(InternedPath::from(format!("/{first}")))
  }
}

fn longest_common_ancestor(a: &InternedPath, b: &InternedPath) -> Option<InternedPath> {
  let a_rest = a.as_str().strip_prefix('/')?;
  let b_rest = b.as_str().strip_prefix('/')?;
  let mut parts: Vec<&str> = Vec::new();
  for (ca, cb) in a_rest.split('/').zip(b_rest.split('/')) {
    if !ca.is_empty() && ca == cb {
      parts.push(ca);
    } else {
      break;
    }
  }
  if parts.is_empty() {
    Some(InternedPath::from("/"))
  } else {
    Some(InternedPath::from(format!("/{}", parts.join("/"))))
  }
}

/// Plans macOS FSEvents watches using a simple per-top-level-subtree common-root
/// strategy:
/// - Filesystem root `/` (when directly watched, e.g. for missing `/package.json`)
///   always stays `NonRecursive`.
/// - Within each top-level subtree (`/Users`, `/private`, `/Volumes`, ...), active
///   `Recursive` roots are retained while they still cover all members without
///   crossing symlinks (avoiding shrink/narrow restarts).
/// - A single directory in a subtree stays `NonRecursive`; 2+ directories fold
///   into their longest common ancestor as a single `Recursive` root (falling back
///   to individual `NonRecursive` entries if a symlink sits at or below that root).
pub(crate) fn plan_macos_common_roots<F>(
  watches: &SlotMap<OsWatchId, NativeWatchEntry>,
  active_os_watches: &InternedPathMap<RecursiveMode>,
  mut is_symlink: F,
) -> InternedPathMap<(RecursiveMode, Vec<OsWatchId>)>
where
  F: FnMut(&InternedPath) -> bool,
{
  let by_watch_path = group_watches_by_path(watches);
  if by_watch_path.is_empty() {
    return InternedPathMap::default();
  }

  let mut desired: InternedPathMap<(RecursiveMode, Vec<OsWatchId>)> = InternedPathMap::default();
  let mut groups: InternedPathMap<Vec<(InternedPath, Vec<OsWatchId>)>> = InternedPathMap::default();

  for (watch_path, ids) in by_watch_path {
    match top_level_bucket(&watch_path) {
      None => {
        // `/` itself stays NonRecursive.
        desired.insert(watch_path, (RecursiveMode::NonRecursive, ids));
      }
      Some(bucket) => {
        groups.entry(bucket).or_default().push((watch_path, ids));
      }
    }
  }

  let mut active_recursive: Vec<InternedPath> = active_os_watches
    .iter()
    .filter_map(|(path, mode)| (*mode == RecursiveMode::Recursive).then_some(path.clone()))
    .collect();
  active_recursive.sort_by_key(|p| p.as_str().len());

  for (_, mut members) in groups {
    members.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));

    // Keep an existing active Recursive root if it already covers every member
    // in this subtree without crossing symlinks (prevents shrink restarts).
    let kept_root = active_recursive.iter().find(|rec| {
      members.iter().all(|(path, _)| {
        (*path == **rec || path.as_path().starts_with(rec.as_path()))
          && !has_symlink_between(rec, path, &mut is_symlink)
      })
    });
    if let Some(rec_root) = kept_root {
      let ids: Vec<OsWatchId> = members.into_iter().flat_map(|(_, ids)| ids).collect();
      desired.insert(rec_root.clone(), (RecursiveMode::Recursive, ids));
      continue;
    }

    if members.len() == 1 {
      let (only_path, ids) = members.into_iter().next().expect("checked len == 1");
      desired.insert(only_path, (RecursiveMode::NonRecursive, ids));
      continue;
    }

    let mut common = members[0].0.clone();
    for (path, _) in members.iter().skip(1) {
      if let Some(lca) = longest_common_ancestor(&common, path) {
        common = lca;
      }
    }

    let can_fold = top_level_bucket(&common).is_some()
      && members
        .iter()
        .all(|(path, _)| !has_symlink_between(&common, path, &mut is_symlink));
    if can_fold {
      let ids: Vec<OsWatchId> = members.into_iter().flat_map(|(_, ids)| ids).collect();
      desired.insert(common, (RecursiveMode::Recursive, ids));
    } else {
      for (path, ids) in members {
        desired.insert(path, (RecursiveMode::NonRecursive, ids));
      }
    }
  }

  desired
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
  for paths in [&mut rec_watches, &mut unwatches, &mut non_rec_watches] {
    paths.sort_by(|a, b| a.as_str().cmp(b.as_str()));
  }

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

/// Installs `desired` onto a clean watcher. If a merged `Recursive` common root
/// cannot be watched (e.g. unreadable ancestor), falls back to watching its
/// surviving members individually as `NonRecursive`.
fn rebuild_from_scratch<O: MacosBatchOps>(
  state: &mut MacosWatchState,
  reset_watcher: bool,
  desired: &InternedPathMap<(RecursiveMode, Vec<OsWatchId>)>,
  watches: &SlotMap<OsWatchId, NativeWatchEntry>,
  ops_backend: &mut O,
  on_watch_error: &mut impl FnMut(&NativeWatchEntry, &notify::Error, bool),
) -> bool {
  if reset_watcher {
    ops_backend.reset_watcher();
  }
  state.registered_os_watches.clear();
  state.stream_running = false;

  let mut pending = build_fresh_watch_ops(desired);
  let mut retained_fallback = false;
  let mut fallback_members: InternedPathMap<Vec<OsWatchId>> = InternedPathMap::default();
  let mut scheduled_fallbacks: InternedPathSet = InternedPathSet::default();

  while !pending.is_empty() {
    let total = pending.len();
    let path_ops: Vec<PathOp> = pending.iter().map(PlannedOp::to_path_op).collect();
    match ops_backend.update_paths(path_ops) {
      Ok(()) => {
        for op in &pending {
          apply_op_to_state(&mut state.registered_os_watches, op);
        }
        state.stream_running = !state.registered_os_watches.is_empty();
        return retained_fallback;
      }
      Err(err) => {
        if !err.origin_present {
          for op in &pending {
            apply_op_to_state(&mut state.registered_os_watches, op);
          }
          state.stream_running = false;
          report_uncovered_entries(state, watches, ops_backend, &err.source, on_watch_error);
          return true;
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
          report_uncovered_entries(state, watches, ops_backend, &err.source, on_watch_error);
          return true;
        }

        match failed_op.kind {
          PlannedOpKind::Watch(RecursiveMode::Recursive) => {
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
            for &id in member_ids {
              let Some(entry) = watches.get(id) else {
                continue;
              };
              let gone = ops_backend.is_dir_gone(entry, &err.source);
              on_watch_error(entry, &err.source, gone);
            }
          }
          PlannedOpKind::Unwatch => {}
        }

        pending = remaining;
      }
    }
  }

  retained_fallback
}

/// Applies the macOS common-root watch plan: uses a single `update_paths` diff
/// on the healthy fast path, and rebuilds from a clean watcher on invalidation,
/// repointed symlink unwatch, stopped stream, or any batch error.
pub(crate) fn flush_macos_plan<O: MacosBatchOps, F>(
  state: &mut MacosWatchState,
  needs_rebuild: bool,
  watches: &SlotMap<OsWatchId, NativeWatchEntry>,
  ops_backend: &mut O,
  mut is_symlink: F,
  mut on_watch_error: impl FnMut(&NativeWatchEntry, &notify::Error, bool),
) -> bool
where
  F: FnMut(&InternedPath) -> bool,
{
  let empty_active = InternedPathMap::default();
  let must_rebuild = needs_rebuild || !state.stream_running;
  let active_for_plan = if must_rebuild {
    &empty_active
  } else {
    &state.registered_os_watches
  };
  let desired = plan_macos_common_roots(watches, active_for_plan, &mut is_symlink);

  if !must_rebuild {
    let diff = build_diff_ops(&state.registered_os_watches, &desired);
    if diff.is_empty() {
      return false;
    }
    let has_repointed_unwatch = diff
      .iter()
      .any(|op| op.kind == PlannedOpKind::Unwatch && ops_backend.unwatch_path_repointed(&op.path));
    if !has_repointed_unwatch {
      let path_ops: Vec<PathOp> = diff.iter().map(PlannedOp::to_path_op).collect();
      if ops_backend.update_paths(path_ops).is_ok() {
        for op in &diff {
          apply_op_to_state(&mut state.registered_os_watches, op);
        }
        state.stream_running = !state.registered_os_watches.is_empty();
        return false;
      }
    }
    // Replan from empty state and rebuild cleanly on any failure or repointed unwatch.
    let fresh_desired = plan_macos_common_roots(watches, &empty_active, &mut is_symlink);
    return rebuild_from_scratch(
      state,
      true,
      &fresh_desired,
      watches,
      ops_backend,
      &mut on_watch_error,
    );
  }

  let reset_watcher = needs_rebuild || !state.registered_os_watches.is_empty();
  rebuild_from_scratch(
    state,
    reset_watcher,
    &desired,
    watches,
    ops_backend,
    &mut on_watch_error,
  )
}

/// Matches watchpack's macOS `RESCAN_DELAY` (200 ms): FSEvents streams start
/// asynchronously in `fseventsd`, so a debounced post-restart rescan catches
/// events produced in the narrow window after `FSEventStreamStart` returns.
const MACOS_POST_RESTART_RESCAN_DELAY_MS: u64 = 200;

/// macOS native watch adapter backed by FSEvents (`notify::RecommendedWatcher`).
///
/// Uses a simple per-top-level-subtree common-root strategy (never promoting `/`
/// to `Recursive`), keeping total FSEvents roots minimal (typically 1–3) and
/// rescanning affected directories whenever watch coverage transitions or the
/// watcher is rebuilt.
pub(crate) struct MacosEventSource {
  watcher: Option<RecommendedWatcher>,
  init_error: Option<String>,
  sink: EventSink,
  router: Arc<Mutex<RouterState>>,
  watches: SlotMap<OsWatchId, NativeWatchEntry>,
  plan_dirty: bool,
  needs_rebuild: bool,
  watch_state: MacosWatchState,
  stream_failed_previously: bool,
  delayed_rescan: Option<tokio::task::JoinHandle<()>>,
}

impl MacosEventSource {
  pub(crate) fn new(sink: EventSink) -> Self {
    let router = Arc::new(Mutex::new(RouterState::default()));
    let (watcher, init_error) =
      match create_recommended_watcher(Arc::clone(&router), Arc::clone(&sink)) {
        Ok(watcher) => (Some(watcher), None),
        Err(err) => (None, Some(format_watcher_init_error(&err))),
      };
    Self {
      watcher,
      init_error,
      sink,
      router,
      watches: SlotMap::with_key(),
      plan_dirty: false,
      needs_rebuild: false,
      watch_state: MacosWatchState::default(),
      stream_failed_previously: false,
      delayed_rescan: None,
    }
  }

  fn active_covering_recursive(
    &self,
    watch_path: &InternedPath,
    check_symlink: bool,
  ) -> Option<InternedPath> {
    if !self.watch_state.stream_running {
      return None;
    }
    let rec_root = covering_recursive_watch(&self.watch_state.registered_os_watches, watch_path)?;
    if self.watch_state.registered_os_watches.get(watch_path) == Some(&RecursiveMode::NonRecursive)
    {
      return None;
    }
    if check_symlink && has_symlink_between(&rec_root, watch_path, &mut is_symlink_dir) {
      return None;
    }
    Some(rec_root)
  }

  #[cfg(feature = "testing")]
  pub(crate) fn is_plan_dirty(&self) -> bool {
    self.plan_dirty
  }

  fn schedule_delayed_rescan(&mut self) {
    if let Some(handle) = self.delayed_rescan.take() {
      handle.abort();
    }
    if let Ok(rt) = tokio::runtime::Handle::try_current() {
      let sink = Arc::clone(&self.sink);
      self.delayed_rescan = Some(rt.spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(
          MACOS_POST_RESTART_RESCAN_DELAY_MS,
        ))
        .await;
        (sink)(OsEvent::RescanAll);
      }));
    }
  }
}

impl Drop for MacosEventSource {
  fn drop(&mut self) {
    if let Some(handle) = self.delayed_rescan.take() {
      handle.abort();
    }
  }
}

impl WatchEventSource for MacosEventSource {
  fn acquire(&mut self, dir_id: DirId, dir_path: InternedPath) -> OsWatchId {
    let logical_path = normalize_dir_path(&dir_path);
    let canonical_path = canonical_dir_key(&logical_path);
    let watch_path = os_watch_path(&logical_path, &canonical_path);
    {
      let mut router = self.router.lock().expect("router lock poisoned");
      router.insert(canonical_path.clone(), dir_id);
      if logical_path != canonical_path {
        router.insert(logical_path.clone(), dir_id);
      }
    }
    let covered = self.active_covering_recursive(&watch_path, true).is_some();
    let id = self.watches.insert(NativeWatchEntry {
      dir_id,
      logical_path,
      canonical_path,
      watch_path,
      active: false,
    });
    if !covered {
      self.plan_dirty = true;
    }
    id
  }

  fn release(&mut self, id: OsWatchId) {
    let Some(entry) = self.watches.remove(id) else {
      return;
    };
    {
      let mut router = self.router.lock().expect("router lock poisoned");
      router.remove(&entry.canonical_path, entry.dir_id);
      if entry.logical_path != entry.canonical_path {
        router.remove(&entry.logical_path, entry.dir_id);
      }
    }
    let directly_registered = self
      .watch_state
      .registered_os_watches
      .contains_key(&entry.watch_path);
    let covered_by_recursive = self.active_covering_recursive(&entry.watch_path, false);
    if !directly_registered && covered_by_recursive.is_none() {
      // Entry was never installed in the OS stream (e.g. failed with
      // MaxFilesWatch or released before first flush); dropping it cannot
      // require modifying active OS watches.
      return;
    }
    let covered_with_remaining = covered_by_recursive.is_some_and(|rec_root| {
      self.watches.values().any(|other| {
        other.watch_path == rec_root || other.watch_path.as_path().starts_with(rec_root.as_path())
      })
    });
    if !covered_with_remaining {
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

  fn fatal_error(&self) -> Option<rspack_error::Error> {
    self
      .init_error
      .as_deref()
      .map(|msg| rspack_error::error!("{msg}"))
  }

  fn flush_plan(&mut self) -> Result<(), Vec<WatchPlanError>> {
    if let Some(msg) = &self.init_error {
      self.plan_dirty = false;
      self.needs_rebuild = false;
      return Err(vec![WatchPlanError::Global(rspack_error::error!("{msg}"))]);
    }
    if !self.plan_dirty {
      return Ok(());
    }
    self.plan_dirty = false;

    let Some(mut watcher) = self.watcher.take() else {
      return Ok(());
    };

    let was_stream_running = self.watch_state.stream_running;
    let before_coverage = if was_stream_running {
      snapshot_watch_coverage(&self.watches, &self.watch_state.registered_os_watches)
    } else {
      Vec::new()
    };

    let mut errors: Vec<WatchPlanError> = Vec::new();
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
        match create_recommended_watcher(Arc::clone(&self.router), Arc::clone(&self.sink)) {
          Ok(watcher) => *self.watcher = watcher,
          Err(err) => {
            tracing::error!(
              target: "rspack_watcher::event_source",
              "failed to recreate macOS disk watcher: {err:?}"
            );
          }
        }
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
      &mut ops,
      is_symlink_dir,
      |entry, err, gone| {
        (sink)(OsEvent::DirError {
          dir_id: entry.dir_id,
          gone,
        });
        if !gone {
          errors.push(WatchPlanError::Dir(
            entry.dir_id,
            rspack_error::error!(err.to_string()),
          ));
        }
      },
    );
    let watcher_was_reset = ops.was_reset;
    // Do not re-arm `plan_dirty` on fallback: retrying a failed root or
    // MaxFilesWatch plan on every subsequent `flush_plan()` without a watch
    // topology change causes an infinite `reset_watcher()` + `RescanAll` loop.
    let _ = retained_fallback;

    self.watcher = Some(watcher);
    if self.watches.is_empty() {
      self.stream_failed_previously = false;
      if let Some(handle) = self.delayed_rescan.take() {
        handle.abort();
      }
    } else if !self.watch_state.stream_running {
      self.stream_failed_previously = true;
    } else if self.stream_failed_previously || watcher_was_reset {
      self.stream_failed_previously = false;
      (self.sink)(OsEvent::RescanAll);
      self.schedule_delayed_rescan();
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
        self.schedule_delayed_rescan();
      }
    }
    if errors.is_empty() {
      Ok(())
    } else {
      Err(errors)
    }
  }

  fn close(&mut self) {
    self.init_error = None;
    if let Some(handle) = self.delayed_rescan.take() {
      handle.abort();
    }
    self.plan_dirty = false;
    self.needs_rebuild = false;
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
