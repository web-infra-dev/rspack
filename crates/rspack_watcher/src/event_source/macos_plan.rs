#![cfg_attr(not(any(target_os = "macos", feature = "testing")), allow(dead_code))]

use notify::{PathOp, RecursiveMode};
use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
use slotmap::SlotMap;

use super::{
  common::NativeWatchEntry,
  reduce_plan::{PlannedWatch, reduce_plan},
};
use crate::{
  graph::OsWatchId,
  paths::{normalize_dir_path, os_dir_path, owner_path},
};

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
  let base_desired = build_reduced_desired(&by_watch_path, target, &mut is_symlink);
  let parents = collect_uncovered_parents(&base_desired, watches);
  if base_desired.len() + parents.len() <= limit {
    let mut desired = base_desired;
    for parent in parents {
      desired.insert(parent, (RecursiveMode::NonRecursive, Vec::new()));
    }
    return desired;
  }

  // Including parent watches would exceed `limit`: try folding them together
  // inside `reduce_plan` (e.g. `/p_i` + `/p_i/d_i` -> `/p_i (Recursive)`).
  let mut combined = by_watch_path;
  for parent in parents {
    combined.entry(parent).or_default();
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
      PlannedOpKind::Unwatch => PathOp::unwatch(std_path),
    }
  }
}

pub(crate) fn diff_to_batch_ops(
  registered_os_watches: &InternedPathMap<RecursiveMode>,
  desired: &InternedPathMap<(RecursiveMode, Vec<OsWatchId>)>,
) -> Vec<PlannedOp> {
  // Split new/upgraded Recursive watches into those that subsume at least one
  // active watch (delta <= 0, run first) and brand-new ones (delta = +1, run
  // after stale unwatches free root slots).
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

  // Phase 2: Unwatch stale paths (NonRecursive first, then Recursive) to free
  // FSEvents root slots before installing any root-increasing watches.
  let mut stale_non_rec: Vec<InternedPath> = Vec::new();
  let mut stale_rec: Vec<InternedPath> = Vec::new();
  for (path, mode) in registered_os_watches {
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
        && registered_os_watches.get(path) != Some(&RecursiveMode::NonRecursive))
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
