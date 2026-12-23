use notify::RecursiveMode;
use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
use slotmap::SlotMap;

use super::{
  common::NativeWatchEntry,
  reduce_plan::{PlannedWatch, reduce_plan},
};
use crate::{
  graph::{DirId, OsWatchId},
  paths::normalize_dir_path,
};

#[cfg_attr(
  not(any(target_os = "macos", target_os = "windows", feature = "testing")),
  allow(dead_code)
)]
pub(crate) fn hysteresis_target(limit: usize) -> usize {
  if limit >= 10 {
    (limit * 9) / 10
  } else {
    limit.max(1)
  }
}

#[cfg_attr(
  not(any(target_os = "macos", target_os = "windows", feature = "testing")),
  allow(dead_code)
)]
pub(crate) fn group_watches_by_path(
  watches: &SlotMap<OsWatchId, NativeWatchEntry>,
) -> InternedPathMap<Vec<OsWatchId>> {
  let mut by_watch_path: InternedPathMap<Vec<OsWatchId>> = InternedPathMap::default();
  for (id, entry) in watches {
    by_watch_path
      .entry(entry.watch_path.clone())
      .or_default()
      .push(id);
  }
  by_watch_path
}

#[cfg_attr(
  not(any(target_os = "macos", target_os = "windows", feature = "testing")),
  allow(dead_code)
)]
fn has_symlink_between<F>(
  root: &InternedPath,
  descendant: &InternedPath,
  is_symlink: &mut F,
) -> bool
where
  F: FnMut(&InternedPath) -> bool,
{
  if is_symlink(root) {
    return true;
  }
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

/// Incremental fast-path planner shared by macOS and Windows: preserves active
/// `Recursive` roots while they cover at least one watched directory (without
/// crossing symlinks), drops 0-member roots, and attaches uncovered dirs as
/// `NonRecursive`.
#[cfg_attr(
  not(any(target_os = "macos", target_os = "windows", feature = "testing")),
  allow(dead_code)
)]
pub(crate) fn build_incremental_desired<F>(
  by_watch_path: &InternedPathMap<Vec<OsWatchId>>,
  active_os_watches: &InternedPathMap<RecursiveMode>,
  is_symlink: &mut F,
) -> InternedPathMap<(RecursiveMode, Vec<OsWatchId>)>
where
  F: FnMut(&InternedPath) -> bool,
{
  let mut active_recursive: Vec<InternedPath> = active_os_watches
    .iter()
    .filter_map(|(path, mode)| (*mode == RecursiveMode::Recursive).then_some(path.clone()))
    .collect();
  active_recursive.sort_by_key(|p| p.as_str().len());

  let mut covered_by: InternedPathMap<Vec<(InternedPath, Vec<OsWatchId>)>> =
    InternedPathMap::default();
  let mut uncovered: Vec<(InternedPath, Vec<OsWatchId>)> = Vec::new();

  for (watch_path, ids) in by_watch_path {
    let covering = active_recursive.iter().find(|rec| {
      (watch_path == *rec || watch_path.as_path().starts_with(rec.as_path()))
        && !has_symlink_between(rec, watch_path, is_symlink)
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
    let ids: Vec<OsWatchId> = members.into_iter().flat_map(|(_, ids)| ids).collect();
    if !ids.is_empty() {
      desired.insert(rec_root, (RecursiveMode::Recursive, ids));
    }
  }
  for (watch_path, ids) in uncovered {
    desired.insert(watch_path, (RecursiveMode::NonRecursive, ids));
  }
  desired
}

/// Runs `reduce_plan` and collects planned watches into the desired OS watch map.
#[cfg_attr(
  not(any(target_os = "macos", target_os = "windows", feature = "testing")),
  allow(dead_code)
)]
pub(crate) fn build_reduced_desired<F>(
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

/// Shared macOS/Windows watch planner: reuses active `Recursive` roots while
/// they cover at least one watched directory (without crossing symlinks), drops
/// 0-member roots, and falls back to `reduce_plan` with a 10% hysteresis buffer
/// (or exact `limit` when `force_reduce` is set).
#[cfg_attr(
  not(any(target_os = "macos", target_os = "windows", feature = "testing")),
  allow(dead_code)
)]
pub(crate) fn plan_limited_watches<F>(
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
  let by_watch_path = group_watches_by_path(watches);
  if by_watch_path.is_empty() {
    return InternedPathMap::default();
  }

  if !force_reduce {
    let incremental = build_incremental_desired(&by_watch_path, active_os_watches, &mut is_symlink);
    if incremental.len() <= limit {
      return incremental;
    }
  }

  let target = if force_reduce {
    limit
  } else {
    hysteresis_target(limit)
  };
  build_reduced_desired(&by_watch_path, target, &mut is_symlink)
}

#[cfg_attr(
  not(any(target_os = "macos", target_os = "windows", feature = "testing")),
  allow(dead_code)
)]
pub(crate) fn path_matches_invalidated(
  active_root: &InternedPath,
  logical_path: &InternedPath,
  canonical_path: &InternedPath,
  watch_path: &InternedPath,
) -> bool {
  *active_root == *watch_path
    || active_root.as_path().starts_with(watch_path.as_path())
    || *active_root == *logical_path
    || active_root.as_path().starts_with(logical_path.as_path())
    || *active_root == *canonical_path
    || active_root.as_path().starts_with(canonical_path.as_path())
}

#[cfg_attr(
  not(any(target_os = "macos", target_os = "windows", feature = "testing")),
  allow(dead_code)
)]
pub(crate) fn record_invalidated_watches(
  reinstall_paths: &mut InternedPathSet,
  active_os_watches: &InternedPathMap<RecursiveMode>,
  logical_path: &InternedPath,
  canonical_path: &InternedPath,
  watch_path: &InternedPath,
) -> bool {
  let mut marked = false;
  for active_root in active_os_watches.keys() {
    if path_matches_invalidated(active_root, logical_path, canonical_path, watch_path) {
      reinstall_paths.insert(active_root.clone());
      marked = true;
    }
  }
  marked
}

#[cfg_attr(not(any(target_os = "windows", feature = "testing")), allow(dead_code))]
pub(crate) trait WatchPlanOps {
  type Error;
  fn watch(&mut self, path: &InternedPath, mode: RecursiveMode) -> Result<(), Self::Error>;
  fn unwatch(&mut self, path: &InternedPath);
  fn is_dir_gone(&self, entry: &NativeWatchEntry, err: &Self::Error) -> bool;
}

#[cfg_attr(
  not(any(target_os = "macos", target_os = "windows", feature = "testing")),
  allow(dead_code)
)]
pub(crate) fn covering_recursive_watch(
  active_os_watches: &InternedPathMap<RecursiveMode>,
  target: &InternedPath,
) -> Option<InternedPath> {
  active_os_watches
    .iter()
    .filter(|(path, mode)| {
      **mode == RecursiveMode::Recursive
        && (*path == target || target.as_path().starts_with(path.as_path()))
    })
    .max_by_key(|(path, _)| path.as_str().len())
    .map(|(path, _)| path.clone())
}

#[cfg_attr(
  not(any(target_os = "macos", target_os = "windows", feature = "testing")),
  allow(dead_code)
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WatchCoverage {
  self_watch: (InternedPath, RecursiveMode),
}

#[cfg_attr(
  not(any(target_os = "macos", target_os = "windows", feature = "testing")),
  allow(dead_code)
)]
fn effective_watch(
  active: &InternedPathMap<RecursiveMode>,
  path: &InternedPath,
) -> Option<(InternedPath, RecursiveMode)> {
  if let Some(&mode) = active.get(path) {
    return Some((path.clone(), mode));
  }
  covering_recursive_watch(active, path).map(|root| (root, RecursiveMode::Recursive))
}

/// Snapshots the active OS watch covering each existing watched directory prior
/// to a plan transition.
#[cfg_attr(
  not(any(target_os = "macos", target_os = "windows", feature = "testing")),
  allow(dead_code)
)]
pub(crate) fn snapshot_watch_coverage(
  watches: &SlotMap<OsWatchId, NativeWatchEntry>,
  active: &InternedPathMap<RecursiveMode>,
) -> Vec<(OsWatchId, DirId, WatchCoverage)> {
  watches
    .iter()
    .filter_map(|(id, entry)| {
      let self_watch = effective_watch(active, &entry.watch_path)?;
      Some((id, entry.dir_id, WatchCoverage { self_watch }))
    })
    .collect()
}

/// Returns the `DirId`s of previously-watched directories whose effective OS
/// watch coverage changed during a plan flush and therefore need an incremental
/// rescan to recover any in-flight events filtered by the newly installed watch's
/// baseline.
#[cfg_attr(
  not(any(target_os = "macos", target_os = "windows", feature = "testing")),
  allow(dead_code)
)]
pub(crate) fn collect_transitioned_dirs(
  before: &[(OsWatchId, DirId, WatchCoverage)],
  watches: &SlotMap<OsWatchId, NativeWatchEntry>,
  after_active: &InternedPathMap<RecursiveMode>,
  reinstalled: &InternedPathSet,
) -> Vec<DirId> {
  let mut dir_ids = Vec::new();
  for (id, dir_id, prev) in before {
    let Some(entry) = watches.get(*id) else {
      continue;
    };
    let next_self = effective_watch(after_active, &entry.watch_path);
    let root_reinstalled = next_self
      .as_ref()
      .is_some_and(|(root, _)| reinstalled.contains(root));
    if next_self.as_ref() != Some(&prev.self_watch) || root_reinstalled {
      dir_ids.push(*dir_id);
    }
  }
  dir_ids
}

/// Applies `desired` to `active_os_watches` in four deterministic phases so
/// scope transitions never leave an unwatched gap:
/// 1. Install or upgrade desired `Recursive` watches.
/// 2. Install new `NonRecursive` watches (paths not currently `Recursive`),
///    while any existing `Recursive` ancestor is still active as fallback.
/// 3. Downgrade `Recursive -> NonRecursive` only if no failing descendant in
///    phases 1–2 requested retaining that ancestor as `Recursive`.
/// 4. Unwatch stale paths not kept by phases 1–3.
#[cfg_attr(not(any(target_os = "windows", feature = "testing")), allow(dead_code))]
pub(crate) fn apply_watch_plan<O: WatchPlanOps>(
  active_os_watches: &mut InternedPathMap<RecursiveMode>,
  desired: &InternedPathMap<(RecursiveMode, Vec<OsWatchId>)>,
  reinstall_paths: &mut InternedPathSet,
  watches: &SlotMap<OsWatchId, NativeWatchEntry>,
  ops: &mut O,
  mut on_watch_error: impl FnMut(&NativeWatchEntry, &O::Error, bool),
) -> bool {
  let mut kept_paths = InternedPathSet::default();
  let mut retain_as_recursive = InternedPathSet::default();
  let mut retained_fallback = false;

  let mut desired_recursive: Vec<&InternedPath> = Vec::new();
  let mut new_non_recursive: Vec<&InternedPath> = Vec::new();
  let mut downgrade_non_recursive: Vec<&InternedPath> = Vec::new();

  for (path, (mode, _)) in desired {
    let force_reinstall = reinstall_paths.contains(path);
    match (active_os_watches.get(path), *mode) {
      (Some(current), target) if *current == target && !force_reinstall => {
        kept_paths.insert(path.clone());
      }
      (_, RecursiveMode::Recursive) => {
        desired_recursive.push(path);
      }
      (Some(RecursiveMode::Recursive), RecursiveMode::NonRecursive) => {
        downgrade_non_recursive.push(path);
      }
      (_, RecursiveMode::NonRecursive) => {
        new_non_recursive.push(path);
      }
    }
  }
  desired_recursive.sort_by(|a, b| a.as_str().cmp(b.as_str()));
  new_non_recursive.sort_by(|a, b| a.as_str().cmp(b.as_str()));
  downgrade_non_recursive.sort_by(|a, b| a.as_str().cmp(b.as_str()));

  // Phase 1: Install or upgrade desired Recursive watches.
  for path in desired_recursive {
    let (_, member_ids) = &desired[path];
    match ops.watch(path, RecursiveMode::Recursive) {
      Ok(()) => {
        active_os_watches.insert(path.clone(), RecursiveMode::Recursive);
        kept_paths.insert(path.clone());
        reinstall_paths.remove(path);
      }
      Err(err) => {
        if reinstall_paths.contains(path) {
          // The old handle on `path` is already invalidated; keep retrying on
          // the next flush rather than treating `path` as a live fallback.
          retained_fallback = true;
        }
        for id in member_ids {
          let Some(entry) = watches.get(*id) else {
            continue;
          };
          let target = &entry.watch_path;
          if ops.is_dir_gone(entry, &err) {
            on_watch_error(entry, &err, true);
            continue;
          }
          if let Some(covering) = covering_recursive_watch(active_os_watches, target)
            && !reinstall_paths.contains(&covering)
          {
            kept_paths.insert(covering.clone());
            retain_as_recursive.insert(covering);
            retained_fallback = true;
            continue;
          }
          if active_os_watches.get(target) == Some(&RecursiveMode::NonRecursive)
            && !reinstall_paths.contains(target)
          {
            kept_paths.insert(target.clone());
            retained_fallback = true;
            continue;
          }
          if let Err(fallback_err) = ops.watch(target, RecursiveMode::NonRecursive) {
            let gone = ops.is_dir_gone(entry, &fallback_err);
            on_watch_error(entry, &fallback_err, gone);
          } else {
            active_os_watches.insert(target.clone(), RecursiveMode::NonRecursive);
            kept_paths.insert(target.clone());
            reinstall_paths.remove(target);
            retained_fallback = true;
          }
        }
      }
    }
  }

  // Phase 2: Install new NonRecursive watches before downgrading any Recursive ancestor.
  for path in new_non_recursive {
    let (_, member_ids) = &desired[path];
    match ops.watch(path, RecursiveMode::NonRecursive) {
      Ok(()) => {
        active_os_watches.insert(path.clone(), RecursiveMode::NonRecursive);
        kept_paths.insert(path.clone());
        reinstall_paths.remove(path);
      }
      Err(err) => {
        let covering = covering_recursive_watch(active_os_watches, path)
          .filter(|c| !reinstall_paths.contains(c));
        if reinstall_paths.contains(path) {
          retained_fallback = true;
        }
        for id in member_ids {
          let Some(entry) = watches.get(*id) else {
            continue;
          };
          let gone = ops.is_dir_gone(entry, &err);
          if !gone && let Some(covering) = &covering {
            kept_paths.insert(covering.clone());
            retain_as_recursive.insert(covering.clone());
            retained_fallback = true;
          } else {
            on_watch_error(entry, &err, gone);
          }
        }
      }
    }
  }

  // Phase 3: Downgrade Recursive -> NonRecursive once all child watches are in place.
  for path in downgrade_non_recursive {
    if retain_as_recursive.contains(path) {
      kept_paths.insert(path.clone());
      retained_fallback = true;
      continue;
    }
    let (_, member_ids) = &desired[path];
    match ops.watch(path, RecursiveMode::NonRecursive) {
      Ok(()) => {
        active_os_watches.insert(path.clone(), RecursiveMode::NonRecursive);
        kept_paths.insert(path.clone());
        reinstall_paths.remove(path);
      }
      Err(err) => {
        // Only treat `path` as a live Recursive fallback when its handle was not invalidated.
        let invalidated = reinstall_paths.contains(path);
        for id in member_ids {
          let Some(entry) = watches.get(*id) else {
            continue;
          };
          let gone = ops.is_dir_gone(entry, &err);
          if !gone && !invalidated {
            kept_paths.insert(path.clone());
            retained_fallback = true;
          } else {
            on_watch_error(entry, &err, gone);
          }
        }
        if invalidated {
          retained_fallback = true;
        }
      }
    }
  }

  // Phase 4: Remove stale OS watches that are no longer needed.
  let mut stale_paths: Vec<InternedPath> = active_os_watches
    .keys()
    .filter(|path| !kept_paths.contains(*path))
    .cloned()
    .collect();
  stale_paths.sort_by(|a, b| a.as_str().cmp(b.as_str()));
  for path in stale_paths {
    active_os_watches.remove(&path);
    ops.unwatch(&path);
  }
  reinstall_paths.retain(|path| active_os_watches.contains_key(path));
  retained_fallback
}
