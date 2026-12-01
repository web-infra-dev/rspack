#[cfg(any(feature = "testing", target_os = "macos", target_os = "windows"))]
use std::path::{Component, Path, PathBuf};

use notify::RecursiveMode;
use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
#[cfg(any(feature = "testing", target_os = "macos", target_os = "windows"))]
use rspack_util::fx_hash::FxHashMap;

use super::state::{InodeLookup, InvalidatedPaths, WatchInner, WatchState};
use crate::{
  paths::PathAccessor,
  watcher_manager::{normalize_dir_path, os_dir_path},
};

type DirRes = (InternedPath, u32, bool, bool);

/// Per-sync memo table reusing `InternedPathMap<usize>` to avoid extra
/// `hashbrown::HashMap` monomorphizations in release binaries.
#[derive(Default)]
pub(super) struct DirCache {
  index: InternedPathMap<usize>,
  entries: Vec<Option<DirRes>>,
  syms: InternedPathMap<usize>,
}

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
      let mut out = Vec::with_capacity(dirs.len());
      for d in dirs {
        out.push(d.clone());
      }
      return out;
    }
    if let Some(ref dir) = self.dir {
      return vec![dir.clone()];
    }
    Vec::new()
  }
}

pub(super) fn is_registered(path_accessor: &PathAccessor<'_>, path: &InternedPath) -> bool {
  path_accessor.files().0.contains(path)
    || path_accessor.directories().0.contains(path)
    || path_accessor.missing().0.contains(path)
}

#[inline(never)]
fn has_ancestor_in(path: &InternedPath, set: &InternedPathSet) -> bool {
  path
    .ancestors()
    .any(|a| set.contains(&InternedPath::from(a)))
}

#[inline(never)]
pub(super) fn collect_dirty(
  state: &WatchState,
  accessor: &PathAccessor<'_>,
  invalidated: &InvalidatedPaths,
) -> InternedPathSet {
  let mut dirty = state.symlink_dependent_paths.clone();
  let targets = &state.subscription_targets;
  let anchors = &state.anchor_roots;
  for (_, added, removed) in [accessor.files(), accessor.directories(), accessor.missing()] {
    for p in added.iter() {
      dirty.insert(p.clone());
    }
    for p in removed.iter() {
      if !is_registered(accessor, &p) && (targets.contains_key(&*p) || anchors.contains_key(&*p)) {
        dirty.insert(p.clone());
      }
    }
  }
  if invalidated.all || !invalidated.paths.is_empty() {
    let inv = &invalidated.paths;
    for p in accessor.all() {
      if invalidated.all || has_ancestor_in(&p, inv) {
        dirty.insert(p);
      }
    }
    for p in targets.keys() {
      if invalidated.all || has_ancestor_in(p, inv) {
        dirty.insert(p.clone());
      }
    }
    for p in anchors.keys() {
      if invalidated.all || has_ancestor_in(p, inv) {
        dirty.insert(p.clone());
      }
    }
  }
  dirty
}

pub(super) fn plan_dirty_targets(
  state: &WatchState,
  path_accessor: &PathAccessor<'_>,
  dirty: &InternedPathSet,
  non_recursive: bool,
) -> Vec<(InternedPath, Option<PlannedTarget>)> {
  let mut cache = DirCache::default();
  let (dirs_all, missing_all) = (path_accessor.directories().0, path_accessor.missing().0);
  let mut out = Vec::with_capacity(dirty.len());
  for path in dirty {
    let next = is_registered(path_accessor, path).then(|| {
      let track = dirs_all.contains(path) || missing_all.contains(path);
      find_existing_directory(path.clone(), &mut cache).map_or_default(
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

#[cfg(any(feature = "testing", target_os = "macos", target_os = "windows"))]
pub(super) fn compute_recursive_roots(
  dir_refs: &InternedPathMap<usize>,
  dir_deltas: &InternedPathMap<usize>,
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
    let delta = dir_deltas.get(dir).copied().unwrap_or(0) as isize;
    if (*count as isize) + delta > 0 {
      add(dir);
    }
  }
  for (dir, &raw_delta) in dir_deltas {
    if !dir_refs.contains_key(dir) && (raw_delta as isize) > 0 {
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

#[cfg(any(feature = "testing", target_os = "macos", target_os = "windows"))]
fn root_bucket_key(path: &Path) -> PathBuf {
  path
    .components()
    .take_while(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
    .map(|c| c.as_os_str())
    .collect()
}

#[cfg(any(feature = "testing", target_os = "macos", target_os = "windows"))]
fn lca_two(a: &Path, b: &Path) -> PathBuf {
  a.components()
    .zip(b.components())
    .take_while(|(ca, cb)| ca == cb)
    .map(|(c, _)| c.as_os_str())
    .collect()
}

pub(super) fn find_existing_directory(path: InternedPath, cache: &mut DirCache) -> Option<DirRes> {
  if let Some(&idx) = cache.index.get(&path) {
    return cache.entries[idx].clone();
  }
  let os_path = os_dir_path(&path);
  let meta = os_path.metadata();
  let found = if meta.as_ref().is_ok_and(|m| m.is_dir()) {
    Some((
      normalize_dir_path(&path),
      0,
      has_symlink_ancestor(&path, &mut cache.syms),
      false,
    ))
  } else {
    let non_dir_sym = os_path.is_symlink();
    let unresolved = meta.is_err() && non_dir_sym;
    path
      .parent()
      .and_then(|p| find_existing_directory(p.into(), cache))
      .map(|(dir, depth, recheck, p_sym)| {
        (dir, depth + 1, recheck || unresolved || p_sym, non_dir_sym)
      })
  };
  let idx = cache.entries.len();
  cache.entries.push(found.clone());
  cache.index.insert(path, idx);
  found
}

fn has_symlink_ancestor(path: &InternedPath, syms: &mut InternedPathMap<usize>) -> bool {
  if let Some(&has_sym) = syms.get(path) {
    return has_sym != 0;
  }
  let has_sym = os_dir_path(path).is_symlink()
    || path
      .parent()
      .is_some_and(|p| has_symlink_ancestor(&p.into(), syms));
  syms.insert(path.clone(), usize::from(has_sym));
  has_sym
}

/// Encodes signed per-directory refcount deltas in `InternedPathMap<usize>` via
/// two's complement wrapping arithmetic to reuse the existing `usize` map type.
pub(super) fn compute_logical_deltas(
  state: &WatchState,
  plans: &[(InternedPath, Option<PlannedTarget>)],
  obsolete_subdirs: &[InternedPath],
) -> InternedPathMap<usize> {
  let mut logical_deltas: InternedPathMap<usize> = InternedPathMap::default();
  for (path, next) in plans {
    for old_dir in state.held_dirs_for(path) {
      let entry = logical_deltas.entry(old_dir).or_default();
      *entry = entry.wrapping_sub(1);
    }
    if let Some(target) = next {
      for new_dir in target.required_dirs() {
        let entry = logical_deltas.entry(new_dir).or_default();
        *entry = entry.wrapping_add(1);
      }
    }
  }
  for dir in obsolete_subdirs {
    if state.context_subdirs.contains(dir) {
      let entry = logical_deltas.entry(dir.clone()).or_default();
      *entry = entry.wrapping_sub(1);
    }
  }
  logical_deltas
}

#[inline(never)]
pub(super) fn compute_obsolete_slots(
  inner: &WatchInner,
  logical_deltas: &InternedPathMap<usize>,
  needed_dirs: &InternedPathSet,
) -> Vec<usize> {
  let mut candidates = Vec::new();
  for (slot, entry) in inner.state.physical_watches.iter().enumerate() {
    let Some(pw) = entry else {
      continue;
    };
    let mut delta: isize = 0;
    for d in &pw.logical_dirs {
      delta += logical_deltas.get(d).copied().unwrap_or(0) as isize;
    }
    if (pw.total_refs as isize) + delta <= 0 {
      candidates.push(slot);
    }
  }
  if candidates.is_empty() {
    return candidates;
  }
  let mut needed_slots = vec![false; inner.state.physical_watches.len()];
  for dir in needed_dirs {
    let lookup = inner
      .backend
      .resolve_inode(dir, RecursiveMode::NonRecursive);
    if let Some(slot) = inner.lookup_slot(dir, lookup) {
      needed_slots[slot] = true;
    }
  }
  candidates.retain(|&slot| !needed_slots[slot]);
  candidates
}

#[inline(never)]
pub(super) fn collect_evicted_and_stale_dirs(
  inner: &mut WatchInner,
  invalidated: &InvalidatedPaths,
  logical_deltas: &InternedPathMap<usize>,
  dirs: &mut InternedPathSet,
) {
  let mut candidates = Vec::new();
  if invalidated.evicted_all || !invalidated.evicted_paths.is_empty() {
    let state = &mut inner.state;
    for (watched_path, &slot) in &state.watched_path_to_slot {
      if !invalidated.evicted_all && !has_ancestor_in(watched_path, &invalidated.evicted_paths) {
        continue;
      }
      let Some(pw) = state.physical_watches[slot].as_mut() else {
        continue;
      };
      pw.evicted = true;
      let mut pick: Option<&InternedPath> = None;
      for d in &pw.logical_dirs {
        let post = (state.logical_refs.get(d).copied().unwrap_or(0) as isize)
          + (logical_deltas.get(d).copied().unwrap_or(0) as isize);
        if post > 0 {
          pick = Some(d);
          if *d == pw.watched_path {
            break;
          }
        }
      }
      if let Some(dir) = pick {
        candidates.push(dir.clone());
      }
    }
  }
  if invalidated.all || !invalidated.paths.is_empty() {
    for dir in inner.state.logical_to_slot.keys() {
      let post = (inner.state.logical_refs.get(dir).copied().unwrap_or(0) as isize)
        + (logical_deltas.get(dir).copied().unwrap_or(0) as isize);
      if post > 0 && (invalidated.all || has_ancestor_in(dir, &invalidated.paths)) {
        candidates.push(dir.clone());
      }
    }
  }
  for dir in candidates {
    if inner
      .backend
      .resolve_inode(&dir, RecursiveMode::NonRecursive)
      != InodeLookup::Missing
    {
      dirs.insert(dir);
    }
  }
}

pub(super) fn commit_non_recursive_plans(
  state: &mut WatchState,
  plans: Vec<(InternedPath, Option<PlannedTarget>)>,
  obsolete_subdirs: &[InternedPath],
) {
  for (path, next) in plans {
    state.symlink_dependent_paths.remove(&path);
    let old_dirs = state.held_dirs_for(&path);
    state.clear_anchor_chain(&path);
    state.subscription_targets.remove(&path);
    for old_dir in old_dirs {
      state.adjust_logical_ref(&old_dir, -1);
    }
    if let Some(target) = next {
      if target.recheck {
        state.symlink_dependent_paths.insert(path.clone());
      }
      if let (Some(root), Some(dirs)) = (target.anchor_root, target.anchor_dirs) {
        for dir in &dirs {
          state.adjust_logical_ref(dir, 1);
        }
        state.set_anchor_chain(&path, root, dirs);
      } else if let Some(dir) = target.dir {
        state.adjust_logical_ref(&dir, 1);
        state.subscription_targets.insert(path, dir);
      }
    }
  }
  state.release_context_subdirs(obsolete_subdirs);
}

#[cfg(any(feature = "testing", target_os = "macos", target_os = "windows"))]
pub(super) fn commit_recursive_plans(
  state: &mut WatchState,
  plans: Vec<(InternedPath, Option<PlannedTarget>)>,
  desired_roots: &InternedPathSet,
) {
  for (path, next) in plans {
    state.symlink_dependent_paths.remove(&path);
    if let Some(old_dir) = state.subscription_targets.remove(&path) {
      state.adjust_recursive_ref(&old_dir, -1);
    }
    if let Some(target) = next {
      if target.recheck {
        state.symlink_dependent_paths.insert(path.clone());
      }
      if let Some(dir) = target.dir {
        state.adjust_recursive_ref(&dir, 1);
        state.subscription_targets.insert(path, dir);
      }
    }
  }
  let mut zero_dirs = Vec::new();
  for (dir, &slot) in &state.logical_to_slot {
    let keep = usize::from(desired_roots.contains(dir));
    if keep == 0 {
      state.logical_refs.remove(dir);
      zero_dirs.push(dir.clone());
    } else {
      state.logical_refs.insert(dir.clone(), 1);
    }
    if let Some(pw) = state.physical_watches[slot].as_mut() {
      pw.total_refs = keep;
    }
  }
  state.zero_ref_dirs.extend(zero_dirs);
}
