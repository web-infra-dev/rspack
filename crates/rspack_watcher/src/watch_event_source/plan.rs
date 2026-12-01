use std::path::{Component, Path, PathBuf};

use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
use rspack_util::fx_hash::FxHashMap;

use super::state::{InvalidatedPaths, WatchState};
use crate::{
  paths::PathAccessor,
  watcher_manager::{normalize_dir_path, os_dir_path},
};

type DirRes = (InternedPath, u32, bool, bool);

#[derive(Default)]
pub(super) struct PlannedTarget {
  pub(super) dir: Option<InternedPath>,
  pub(super) recheck: bool,
  pub(super) anchor_root: Option<InternedPath>,
  pub(super) anchor_dirs: Option<InternedPathSet>,
}

impl PlannedTarget {
  pub(super) fn required_dirs(&self) -> Vec<InternedPath> {
    if let Some(ref dirs) = self.anchor_dirs {
      return dirs.iter().cloned().collect();
    }
    self.dir.iter().cloned().collect()
  }
}

pub(super) fn is_registered(path_accessor: &PathAccessor<'_>, path: &InternedPath) -> bool {
  path_accessor.files().0.contains(path)
    || path_accessor.directories().0.contains(path)
    || path_accessor.missing().0.contains(path)
}

pub(super) fn collect_dirty(
  state: &WatchState,
  accessor: &PathAccessor<'_>,
  invalidated: &InvalidatedPaths,
) -> InternedPathSet {
  let mut dirty = state.symlink_dependent_paths.clone();
  let targets = &state.subscription_targets;
  for (_, added, removed) in [accessor.files(), accessor.directories(), accessor.missing()] {
    dirty.extend(added.iter().map(|p| p.clone()));
    for p in removed.iter() {
      if !is_registered(accessor, &p) && targets.contains_key(&*p) {
        dirty.insert(p.clone());
      }
    }
  }
  if invalidated.all {
    dirty.extend(accessor.all());
    dirty.extend(targets.keys().cloned());
  } else if !invalidated.paths.is_empty() {
    let inv = &invalidated.paths;
    let has_inv = |p: &InternedPath| p.ancestors().any(|a| inv.contains(&InternedPath::from(a)));
    dirty.extend(accessor.all().filter(&has_inv));
    dirty.extend(targets.keys().filter(|p| has_inv(p)).cloned());
  }
  dirty
}

pub(super) fn plan_dirty_targets(
  state: &WatchState,
  path_accessor: &PathAccessor<'_>,
  dirty: &InternedPathSet,
  non_recursive: bool,
) -> Vec<(InternedPath, Option<PlannedTarget>)> {
  let (mut res, mut syms) = (InternedPathMap::default(), InternedPathMap::default());
  let (dirs_all, missing_all) = (path_accessor.directories().0, path_accessor.missing().0);
  let mut out = Vec::with_capacity(dirty.len());
  for path in dirty {
    let next = is_registered(path_accessor, path).then(|| {
      let track = dirs_all.contains(path) || missing_all.contains(path);
      find_existing_directory(path.clone(), &mut res, &mut syms).map_or_default(
        |(dir, depth, recheck, non_dir_symlink)| {
          let anchored = depth >= 2 || (depth == 1 && track);
          let (anchor_root, anchor_dirs) = if non_recursive && anchored {
            let old_root = state.anchor_roots.get(path);
            let (root, dirs) = resolve_anchor_chain(old_root, &dir);
            (Some(root), Some(dirs))
          } else {
            (None, None)
          };
          PlannedTarget {
            dir: Some(dir),
            recheck: recheck || (non_dir_symlink && track),
            anchor_root,
            anchor_dirs,
          }
        },
      )
    });
    out.push((path.clone(), next));
  }
  out
}

pub(super) fn resolve_anchor_chain(
  old_root: Option<&InternedPath>,
  deepest: &InternedPath,
) -> (InternedPath, InternedPathSet) {
  let keep_root = old_root.is_some_and(|root| {
    deepest.as_path().starts_with(root.as_path()) && os_dir_path(root).is_dir()
  });
  let root_anchor = if keep_root {
    old_root.expect("checked above").clone()
  } else {
    deepest.clone()
  };
  let watched_dirs = build_anchor_chain(&root_anchor, deepest);
  (root_anchor, watched_dirs)
}

fn build_anchor_chain(root_anchor: &InternedPath, deepest: &InternedPath) -> InternedPathSet {
  let mut dirs = InternedPathSet::default();
  let mut cur = deepest.clone();
  loop {
    dirs.insert(cur.clone());
    if cur == *root_anchor {
      break;
    }
    let Some(parent) = cur.parent() else {
      break;
    };
    let parent_norm = normalize_dir_path(&InternedPath::from(parent));
    if parent_norm == cur {
      break;
    }
    cur = parent_norm;
  }
  dirs
}

pub(super) fn collect_affected_anchors(
  anchor_children: &InternedPathMap<InternedPathSet>,
  norm: &InternedPath,
) -> InternedPathSet {
  let mut affected = InternedPathSet::default();
  let np = norm.as_path();
  for (anchor, targets) in anchor_children {
    let is_ancestor = np.starts_with(anchor.as_path());
    if is_ancestor || anchor.as_path().starts_with(np) {
      for target in targets
        .iter()
        .filter(|t| !is_ancestor || t.as_path().starts_with(np))
      {
        affected.insert(target.clone());
      }
    }
  }
  affected
}

pub(super) fn compute_recursive_roots(
  dir_refs: &InternedPathMap<usize>,
  dir_deltas: &InternedPathMap<isize>,
) -> InternedPathSet {
  let mut buckets: FxHashMap<PathBuf, PathBuf> = FxHashMap::default();
  let mut add = |dir: &InternedPath| {
    let key = root_bucket_key(dir.as_path());
    buckets
      .entry(key)
      .and_modify(|lca| *lca = lca_two(lca, dir.as_path()))
      .or_insert_with(|| dir.as_path().to_path_buf());
  };
  for (dir, count) in dir_refs {
    if (*count as isize) + dir_deltas.get(dir).copied().unwrap_or(0) > 0 {
      add(dir);
    }
  }
  for (dir, delta) in dir_deltas {
    if !dir_refs.contains_key(dir) && *delta > 0 {
      add(dir);
    }
  }
  buckets
    .into_values()
    .filter_map(|mut lca| {
      while !lca.as_os_str().is_empty() && !os_dir_path(&lca).is_dir() {
        lca = lca.parent()?.to_path_buf();
      }
      (!lca.as_os_str().is_empty()).then(|| normalize_dir_path(&InternedPath::from(lca)))
    })
    .collect()
}

fn root_bucket_key(path: &Path) -> PathBuf {
  path
    .components()
    .take_while(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
    .map(|c| c.as_os_str())
    .collect()
}

fn lca_two(a: &Path, b: &Path) -> PathBuf {
  a.components()
    .zip(b.components())
    .take_while(|(ca, cb)| ca == cb)
    .map(|(c, _)| c.as_os_str())
    .collect()
}

pub(super) fn find_existing_directory(
  path: InternedPath,
  res: &mut InternedPathMap<Option<DirRes>>,
  syms: &mut InternedPathMap<bool>,
) -> Option<DirRes> {
  if let Some(cached) = res.get(&path) {
    return cached.clone();
  }
  let os_path = os_dir_path(&path);
  let meta = os_path.metadata();
  let found = if meta.as_ref().is_ok_and(|m| m.is_dir()) {
    Some((
      normalize_dir_path(&path),
      0,
      has_symlink_ancestor(&path, syms),
      false,
    ))
  } else {
    let non_dir_sym = os_path.is_symlink();
    let unresolved = meta.is_err() && non_dir_sym;
    path
      .parent()
      .and_then(|p| find_existing_directory(p.into(), res, syms))
      .map(|(dir, depth, recheck, p_sym)| {
        (dir, depth + 1, recheck || unresolved || p_sym, non_dir_sym)
      })
  };
  res.insert(path, found.clone());
  found
}

fn has_symlink_ancestor(path: &InternedPath, syms: &mut InternedPathMap<bool>) -> bool {
  if let Some(has_sym) = syms.get(path) {
    return *has_sym;
  }
  let has_sym = os_dir_path(path).is_symlink()
    || path
      .parent()
      .is_some_and(|p| has_symlink_ancestor(&p.into(), syms));
  syms.insert(path.clone(), has_sym);
  has_sym
}
