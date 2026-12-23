#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use notify::{PathOp, RecursiveMode};
use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
use slotmap::SlotMap;

use super::{
  common::NativeWatchEntry,
  watch_plan::{
    build_incremental_desired, build_reduced_desired, group_watches_by_path, hysteresis_target,
  },
};
use crate::{
  graph::OsWatchId,
  paths::{os_dir_path, owner_path},
};

fn is_covered_by_recursive_roots(recursive_roots: &[InternedPath], path: &InternedPath) -> bool {
  recursive_roots
    .iter()
    .any(|root| path == root || path.as_path().starts_with(root.as_path()))
}

pub(crate) fn collect_uncovered_parents(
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
    if *mode == RecursiveMode::Recursive
      && let Some(p_root) = owner_path(path)
      && &p_root != path
      && !desired.contains_key(&p_root)
      && !is_covered_by_recursive_roots(&rec_roots, &p_root)
      && seen.insert(p_root.clone())
    {
      parents.push(p_root);
    }
    // Always preserve uncovered `parent_watches` for every member — including
    // members folded under a `Recursive` root — so symlink logical parents
    // outside the folded canonical subtree stay watched.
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
  parents.sort_by(|a, b| a.as_str().cmp(b.as_str()));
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
///    total roots over `limit`, tries folding them inside `reduce_plan`; if
///    irreducible auxiliary parents still exceed `limit`, falls back to the
///    watched-directory-only plan and fills remaining slots up to `limit`.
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
  let by_watch_path = group_watches_by_path(watches);
  if by_watch_path.is_empty() {
    return InternedPathMap::default();
  }

  // Fast / incremental path: preserve active recursive coverage when it fits.
  if !force_reduce {
    let mut desired = build_incremental_desired(&by_watch_path, active_os_watches, &mut is_symlink);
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
  let base_desired = build_reduced_desired(&by_watch_path, target, &mut is_symlink);
  let parents = collect_uncovered_parents(&base_desired, watches);
  if base_desired.len() + parents.len() <= limit {
    let mut desired = base_desired;
    for parent in parents {
      desired.insert(parent, (RecursiveMode::NonRecursive, Vec::new()));
    }
    return desired;
  }

  // Including parent watches would exceed `limit`: fold all raw watched
  // directories together with all raw `parent_watches` inside `reduce_plan`
  // so the second pass cannot lose a parent transiently covered by the first pass.
  let mut combined = by_watch_path;
  for entry in watches.values() {
    for parent in &entry.parent_watches {
      combined.entry(parent.clone()).or_default();
    }
  }
  let combined_desired = build_reduced_desired(&combined, target, &mut is_symlink);
  // Never let irreducible auxiliary parent watches push total roots above `limit`.
  let mut desired = if combined_desired.len() <= limit {
    combined_desired
  } else {
    base_desired
  };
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
      // If a symlink replaces this root, notify 9 can remove the target's independent watch.
      // https://github.com/stormslowly/rspack-pr-reproductions/tree/main/275-17966-b0979a9
      PlannedOpKind::Unwatch => PathOp::unwatch(std_path),
    }
  }
}

pub(crate) fn diff_to_batch_ops(
  registered_os_watches: &InternedPathMap<RecursiveMode>,
  desired: &InternedPathMap<(RecursiveMode, Vec<OsWatchId>)>,
) -> Vec<PlannedOp> {
  // Phase 1: Split new/upgraded Recursive watches into those that subsume at
  // least one active watch (delta <= 0, run first) and brand-new ones (delta =
  // +1, run after stale unwatches free root slots).
  let mut shrinking_rec: Vec<(usize, InternedPath)> = Vec::new();
  let mut growing_rec: Vec<InternedPath> = Vec::new();
  for (path, (mode, _)) in desired {
    if *mode == RecursiveMode::Recursive
      && registered_os_watches.get(path) != Some(&RecursiveMode::Recursive)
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
        Some(RecursiveMode::NonRecursive) => {}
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
