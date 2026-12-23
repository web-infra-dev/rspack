#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use notify::{PathOp, RecursiveMode};
use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
use slotmap::SlotMap;

use super::{common::NativeWatchEntry, watch_plan::plan_limited_watches};
use crate::{graph::OsWatchId, paths::os_dir_path};

/// Computes the desired macOS FSEvents watch map within `limit` stream roots.
///
/// Because `notify 9`'s FSEvents backend sets `kFSEventStreamCreateFlagWatchRoot`
/// and preserves `ROOT_CHANGED` events, ordinary watched directories do not need
/// auxiliary parent watches; symlink hop/parent directories are watched as
/// first-class `DirNode`s by the graph engine (`ParentGuard` / `FileHop` /
/// `DirHop`).
pub(crate) fn plan_macos_watches<F>(
  watches: &SlotMap<OsWatchId, NativeWatchEntry>,
  active_os_watches: &InternedPathMap<RecursiveMode>,
  limit: usize,
  force_reduce: bool,
  is_symlink: F,
) -> InternedPathMap<(RecursiveMode, Vec<OsWatchId>)>
where
  F: FnMut(&InternedPath) -> bool,
{
  plan_limited_watches(watches, active_os_watches, limit, force_reduce, is_symlink)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PlannedOpKind {
  Watch(RecursiveMode),
  Unwatch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlannedOp {
  pub(crate) path: InternedPath,
  pub(crate) kind: PlannedOpKind,
}

impl PlannedOp {
  pub(crate) fn to_path_op(&self) -> PathOp {
    let std_path = os_dir_path(&self.path).as_std_path().to_path_buf();
    match self.kind {
      PlannedOpKind::Watch(RecursiveMode::Recursive) => PathOp::watch_recursive(std_path),
      PlannedOpKind::Watch(RecursiveMode::NonRecursive) => PathOp::watch_non_recursive(std_path),
      // TODO(notify): Fix FSEvents unwatch upstream to prefer the original registration.
      // Until upstream fixes `watched_path`, `execute_macos_batch` resets the watcher
      // before running an `Unwatch` whose path has been repointed through a symlink.
      // https://github.com/stormslowly/rspack-pr-reproductions/tree/main/275-17966-b0979a9
      PlannedOpKind::Unwatch => PathOp::unwatch(std_path),
    }
  }
}

pub(crate) fn diff_to_batch_ops(
  registered_os_watches: &InternedPathMap<RecursiveMode>,
  desired: &InternedPathMap<(RecursiveMode, Vec<OsWatchId>)>,
  reinstall_paths: &InternedPathSet,
) -> Vec<PlannedOp> {
  // Phase 1: Split new/upgraded Recursive watches into those that subsume at
  // least one active watch (delta <= 0, run first) and brand-new ones (delta =
  // +1, run after stale unwatches free root slots).
  let mut shrinking_rec: Vec<(usize, InternedPath)> = Vec::new();
  let mut growing_rec: Vec<InternedPath> = Vec::new();
  for (path, (mode, _)) in desired {
    if *mode == RecursiveMode::Recursive
      && (registered_os_watches.get(path) != Some(&RecursiveMode::Recursive)
        || reinstall_paths.contains(path))
    {
      let subsumed = registered_os_watches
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

  // Phase 2 vs Phase 6: Unwatch stale paths that do NOT cover any incoming
  // replacement watch first (to free FSEvents root slots before root-increasing
  // watches). Defer any stale Recursive root that still covers a `growing_rec`
  // or `new_non_rec` target until AFTER those replacements succeed (installing
  // descendants under an active Recursive root costs 0 extra stream roots in
  // notify, and keeping the old Recursive root alive preserves fallback coverage
  // if a replacement op fails).
  let mut new_non_rec: Vec<InternedPath> = Vec::new();
  let mut downgrade_non_rec: Vec<InternedPath> = Vec::new();
  for (path, (mode, _)) in desired {
    if *mode == RecursiveMode::NonRecursive {
      match registered_os_watches.get(path) {
        Some(RecursiveMode::NonRecursive) if !reinstall_paths.contains(path) => {}
        Some(RecursiveMode::NonRecursive) => new_non_rec.push(path.clone()),
        Some(RecursiveMode::Recursive) => downgrade_non_rec.push(path.clone()),
        None => new_non_rec.push(path.clone()),
      }
    }
  }
  new_non_rec.sort_by(|a, b| a.as_str().cmp(b.as_str()));
  downgrade_non_rec.sort_by(|a, b| a.as_str().cmp(b.as_str()));

  let mut stale_non_rec: Vec<InternedPath> = Vec::new();
  let mut stale_non_covering_rec: Vec<InternedPath> = Vec::new();
  let mut stale_covering_rec: Vec<InternedPath> = Vec::new();
  for (path, mode) in registered_os_watches {
    if !desired.contains_key(path) {
      if *mode == RecursiveMode::Recursive {
        let covers_replacement = growing_rec
          .iter()
          .chain(new_non_rec.iter())
          .any(|target| target == path || target.as_path().starts_with(path.as_path()));
        if covers_replacement {
          stale_covering_rec.push(path.clone());
        } else {
          stale_non_covering_rec.push(path.clone());
        }
      } else {
        stale_non_rec.push(path.clone());
      }
    }
  }
  stale_non_rec.sort_by(|a, b| a.as_str().cmp(b.as_str()));
  stale_non_covering_rec.sort_by(|a, b| a.as_str().cmp(b.as_str()));
  stale_covering_rec.sort_by(|a, b| a.as_str().cmp(b.as_str()));

  let mut ops = Vec::with_capacity(
    shrinking_rec.len()
      + stale_non_rec.len()
      + stale_non_covering_rec.len()
      + growing_rec.len()
      + new_non_rec.len()
      + downgrade_non_rec.len()
      + stale_covering_rec.len(),
  );
  for (_, path) in shrinking_rec {
    ops.push(PlannedOp {
      path,
      kind: PlannedOpKind::Watch(RecursiveMode::Recursive),
    });
  }
  for path in stale_non_rec.into_iter().chain(stale_non_covering_rec) {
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
  for path in new_non_rec.into_iter().chain(downgrade_non_rec) {
    ops.push(PlannedOp {
      path,
      kind: PlannedOpKind::Watch(RecursiveMode::NonRecursive),
    });
  }
  for path in stale_covering_rec {
    ops.push(PlannedOp {
      path,
      kind: PlannedOpKind::Unwatch,
    });
  }
  ops
}
