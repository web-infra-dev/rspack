use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};

use rspack_paths::{AssertUtf8, InternedPath};
use rspack_util::fx_hash::FxHashMap;

use crate::{
  link_resolver::strip_windows_verbatim,
  paths::{normalize_dir_path, os_dir_path, owner_path},
  watcher_manager::WatcherManager,
};

pub(crate) type ScopeId = u64;
pub(crate) type RealChain = Arc<[InternedPath]>;

pub(crate) enum ClaimOutcome {
  Claimed,
  Waiting,
}

struct ScopeTarget {
  real_path: InternedPath,
  owner: Option<(InternedPath, InternedPath)>,
  waiting: Vec<(InternedPath, InternedPath)>,
}

impl ScopeTarget {
  fn is_empty(&self) -> bool {
    self.owner.is_none() && self.waiting.is_empty()
  }
}

#[inline(never)]
fn remove_waiting_matches(
  queue: &mut Vec<(InternedPath, InternedPath)>,
  dir: &InternedPath,
  entry: Option<&InternedPath>,
) {
  let mut i = 0;
  while i < queue.len() {
    let matched = queue[i].0 == *dir && entry.is_none_or(|e| queue[i].1 == *e);
    if matched {
      queue.remove(i);
    } else {
      i += 1;
    }
  }
}

/// Tracks which symlink owns each followed external directory target within a
/// context tree, matching Watchpack's `SymlinkScope` deduplication and handover.
#[derive(Default)]
pub(crate) struct SymlinkScope {
  targets: Vec<ScopeTarget>,
}

impl SymlinkScope {
  pub(crate) fn is_empty(&self) -> bool {
    self.targets.is_empty()
  }

  fn find_idx(&self, real_path: &InternedPath) -> Option<usize> {
    self.targets.iter().position(|t| &t.real_path == real_path)
  }

  #[inline(never)]
  pub(crate) fn claim_target(
    &mut self,
    parent_dir: &InternedPath,
    entry_path: &InternedPath,
    real_path: &InternedPath,
  ) -> ClaimOutcome {
    let idx = match self.find_idx(real_path) {
      Some(idx) => idx,
      None => {
        self.targets.push(ScopeTarget {
          real_path: real_path.clone(),
          owner: Some((parent_dir.clone(), entry_path.clone())),
          waiting: Vec::new(),
        });
        return ClaimOutcome::Claimed;
      }
    };
    let target = &mut self.targets[idx];
    if let Some((owner_dir, owner_entry)) = &target.owner {
      if owner_dir != parent_dir || owner_entry != entry_path {
        if !target
          .waiting
          .iter()
          .any(|(d, p)| d == parent_dir && p == entry_path)
        {
          target
            .waiting
            .push((parent_dir.clone(), entry_path.clone()));
        }
        return ClaimOutcome::Waiting;
      }
      return ClaimOutcome::Claimed;
    }

    remove_waiting_matches(&mut target.waiting, parent_dir, Some(entry_path));
    target.owner = Some((parent_dir.clone(), entry_path.clone()));
    ClaimOutcome::Claimed
  }

  #[inline(never)]
  pub(crate) fn release_target(
    &mut self,
    real_path: &InternedPath,
    parent_dir: &InternedPath,
    entry_path: &InternedPath,
  ) -> Option<(InternedPath, InternedPath)> {
    let idx = self.find_idx(real_path)?;
    let target = &mut self.targets[idx];
    let owned_by_caller = target
      .owner
      .as_ref()
      .is_some_and(|(d, p)| d == parent_dir && p == entry_path);
    if !owned_by_caller {
      return None;
    }
    target.owner = None;
    let next = if target.waiting.is_empty() {
      None
    } else {
      Some(target.waiting.remove(0))
    };
    if target.is_empty() {
      self.targets.swap_remove(idx);
    }
    next
  }

  #[inline(never)]
  pub(crate) fn pop_waiting(
    &mut self,
    real_path: &InternedPath,
  ) -> Option<(InternedPath, InternedPath)> {
    let idx = self.find_idx(real_path)?;
    let target = &mut self.targets[idx];
    let next = if target.waiting.is_empty() {
      None
    } else {
      Some(target.waiting.remove(0))
    };
    if target.is_empty() {
      self.targets.swap_remove(idx);
    }
    next
  }

  #[inline(never)]
  fn forget_waiting(&mut self, dir: &InternedPath, entry: Option<&InternedPath>) {
    let mut i = 0;
    while i < self.targets.len() {
      remove_waiting_matches(&mut self.targets[i].waiting, dir, entry);
      if self.targets[i].is_empty() {
        self.targets.swap_remove(i);
      } else {
        i += 1;
      }
    }
  }
}

#[derive(Default)]
struct SymlinkScopesInner {
  next_id: ScopeId,
  scopes: Vec<(ScopeId, SymlinkScope)>,
}

impl SymlinkScopesInner {
  fn find_mut(&mut self, id: ScopeId) -> Option<(usize, &mut SymlinkScope)> {
    for (idx, (sid, scope)) in self.scopes.iter_mut().enumerate() {
      if *sid == id {
        return Some((idx, scope));
      }
    }
    None
  }

  fn get_or_insert(&mut self, id: ScopeId) -> &mut SymlinkScope {
    if let Some(pos) = self.scopes.iter().position(|(sid, _)| *sid == id) {
      return &mut self.scopes[pos].1;
    }
    self.scopes.push((id, SymlinkScope::default()));
    let last = self.scopes.len() - 1;
    &mut self.scopes[last].1
  }

  fn prune_if_empty(&mut self, idx: usize) {
    if self.scopes[idx].1.is_empty() {
      self.scopes.swap_remove(idx);
    }
  }
}

/// Thread-safe registry of per-context-tree `SymlinkScope` instances.
///
/// Lock-order invariant: never acquire while holding a `WatcherManager::directories`
/// shard guard.
#[derive(Default)]
pub(crate) struct SymlinkScopes {
  inner: RwLock<SymlinkScopesInner>,
}

pub(crate) type ScopeEdgeSnapshot = (
  Vec<(InternedPath, InternedPath, InternedPath)>,
  Vec<(InternedPath, InternedPath, InternedPath)>,
);

impl SymlinkScopes {
  fn read(&self) -> RwLockReadGuard<'_, SymlinkScopesInner> {
    self.inner.read().expect("symlink_scopes poisoned")
  }

  fn write(&self) -> RwLockWriteGuard<'_, SymlinkScopesInner> {
    self.inner.write().expect("symlink_scopes poisoned")
  }

  #[inline(never)]
  pub(crate) fn create_scope(&self) -> ScopeId {
    let mut inner = self.write();
    inner.next_id += 1;
    let id = inner.next_id;
    inner.scopes.push((id, SymlinkScope::default()));
    id
  }

  #[inline(never)]
  pub(crate) fn contains(&self, id: ScopeId) -> bool {
    self.read().scopes.iter().any(|(sid, _)| *sid == id)
  }

  pub(crate) fn is_empty(&self) -> bool {
    self.read().scopes.is_empty()
  }

  #[inline(never)]
  pub(crate) fn claim_target(
    &self,
    id: ScopeId,
    parent_dir: &InternedPath,
    entry_path: &InternedPath,
    real_path: &InternedPath,
  ) -> ClaimOutcome {
    self
      .write()
      .get_or_insert(id)
      .claim_target(parent_dir, entry_path, real_path)
  }

  #[inline(never)]
  pub(crate) fn release_target(
    &self,
    id: ScopeId,
    real_path: &InternedPath,
    parent_dir: &InternedPath,
    entry_path: &InternedPath,
  ) -> Option<(InternedPath, InternedPath)> {
    let mut inner = self.write();
    let (idx, scope) = inner.find_mut(id)?;
    let next = scope.release_target(real_path, parent_dir, entry_path);
    inner.prune_if_empty(idx);
    next
  }

  #[inline(never)]
  pub(crate) fn pop_waiting(
    &self,
    id: ScopeId,
    real_path: &InternedPath,
  ) -> Option<(InternedPath, InternedPath)> {
    let mut inner = self.write();
    let (idx, scope) = inner.find_mut(id)?;
    let next = scope.pop_waiting(real_path);
    inner.prune_if_empty(idx);
    next
  }

  #[inline(never)]
  fn forget_waiting(&self, id: ScopeId, dir: &InternedPath, entry: Option<&InternedPath>) {
    let mut inner = self.write();
    if let Some((idx, scope)) = inner.find_mut(id) {
      scope.forget_waiting(dir, entry);
      inner.prune_if_empty(idx);
    }
  }

  pub(crate) fn forget_waiting_for_dir(&self, id: ScopeId, dir: &InternedPath) {
    self.forget_waiting(id, dir, None);
  }

  pub(crate) fn forget_waiting_entry(
    &self,
    id: ScopeId,
    dir: &InternedPath,
    entry_path: &InternedPath,
  ) {
    self.forget_waiting(id, dir, Some(entry_path));
  }

  #[inline(never)]
  pub(crate) fn snapshot_edges(&self) -> ScopeEdgeSnapshot {
    let inner = self.read();
    let mut owners = Vec::new();
    let mut waiting = Vec::new();
    for (_, scope) in &inner.scopes {
      for target in &scope.targets {
        if let Some((parent_dir, entry_path)) = &target.owner {
          owners.push((
            parent_dir.clone(),
            entry_path.clone(),
            target.real_path.clone(),
          ));
        }
        for (parent_dir, entry_path) in &target.waiting {
          waiting.push((
            parent_dir.clone(),
            entry_path.clone(),
            target.real_path.clone(),
          ));
        }
      }
    }
    (owners, waiting)
  }

  pub(crate) fn clear(&self) {
    self.write().scopes.clear();
  }
}

/// Returns `true` when `candidate_ancestor` is equal to or an ancestor of `descendant`.
pub(crate) fn is_same_or_ancestor(
  candidate_ancestor: &InternedPath,
  descendant: &InternedPath,
) -> bool {
  descendant
    .as_path()
    .starts_with(candidate_ancestor.as_path())
}

/// Canonicalizes `dir_path` (normalized) and appends it to `base` to track the
/// physical ancestry chain across symlink hops for cycle detection.
#[inline(never)]
pub(crate) fn extend_real_chain(dir_path: &InternedPath, base: Option<&RealChain>) -> RealChain {
  let canonical = std::fs::canonicalize(os_dir_path(dir_path).as_ref()).map_or_else(
    |_| dir_path.clone(),
    |p| normalize_dir_path(&InternedPath::from(strip_windows_verbatim(p.assert_utf8()))),
  );
  let base_slice = base.map_or(&[][..], |b| &**b);
  let mut items = Vec::with_capacity(base_slice.len() + 1);
  items.extend(base_slice.iter().cloned());
  items.push(canonical);
  RealChain::from(items)
}

/// Scheme A root-reachability Mark-Sweep GC: collects any directory watcher
/// unreachable from active explicit directory/file/missing roots (e.g.
/// disconnected mutual symlink cycles).
#[inline(never)]
pub(crate) fn collect_unreachable_dirs(manager: &WatcherManager) -> Vec<InternedPath> {
  let len = manager.directories.len();
  let mut paths = Vec::with_capacity(len);
  let mut path_to_idx: FxHashMap<InternedPath, usize> =
    FxHashMap::with_capacity_and_hasher(len, Default::default());
  let mut neighbor_paths: Vec<Vec<InternedPath>> = Vec::with_capacity(len);
  let mut stack = Vec::new();
  let mut visited = vec![false; len];

  for entry in manager.directories.iter() {
    let dir = entry.key().clone();
    let dw = entry.value();
    let mut neighbors = Vec::new();
    if dw.nested_watching {
      neighbors.extend(dw.nested_child_dirs());
      dw.extend_followed_targets(&mut neighbors);
    }
    if let Some(links) = &dw.links {
      neighbors.extend(links.watch_dirs());
    }
    if dw.is_watching_parent()
      && let Some(parent) = owner_path(&dir)
    {
      neighbors.push(parent);
    }
    let idx = paths.len();
    let is_root = dw.has_explicit_directory_sub()
      || !dw.entry_subscribers().is_empty()
      || (!dw.has_any_owner() && dw.has_observed_activity());
    path_to_idx.insert(dir.clone(), idx);
    paths.push(dir);
    neighbor_paths.push(neighbors);
    if is_root {
      if idx >= visited.len() {
        visited.resize(idx + 1, false);
      }
      visited[idx] = true;
      stack.push(idx);
    }
  }
  visited.resize(paths.len(), false);

  while let Some(idx) = stack.pop() {
    for next_path in &neighbor_paths[idx] {
      if let Some(&next_idx) = path_to_idx.get(next_path)
        && !visited[next_idx]
      {
        visited[next_idx] = true;
        stack.push(next_idx);
      }
    }
  }

  let mut unreachable = Vec::new();
  for (idx, dir) in paths.into_iter().enumerate() {
    if !visited[idx] {
      unreachable.push(dir);
    }
  }
  unreachable
}

/// Scheme A Tarjan SCC safe-time aggregation over `NestedChild` and followed
/// symlink edges. Tarjan outputs SCCs in reverse topological order, so a single
/// pass propagates descendant `safe_time`s and equates all nodes inside a mutual cycle.
#[inline(never)]
pub(crate) fn compute_scc_safe_times(local_safe: &[u64], edges: &[Vec<usize>]) -> Vec<u64> {
  let n = local_safe.len();
  struct Tarjan<'a> {
    local_safe: &'a [u64],
    edges: &'a [Vec<usize>],
    next_index: u32,
    indices: Vec<u32>,
    lowlink: Vec<u32>,
    on_stack: Vec<bool>,
    stack: Vec<usize>,
    result: Vec<u64>,
  }

  impl Tarjan<'_> {
    #[inline(never)]
    fn strongconnect(&mut self, v: usize) {
      let idx = self.next_index;
      self.next_index += 1;
      self.indices[v] = idx;
      self.lowlink[v] = idx;
      self.stack.push(v);
      self.on_stack[v] = true;

      for &w in &self.edges[v] {
        if self.indices[w] == 0 {
          self.strongconnect(w);
          self.lowlink[v] = self.lowlink[v].min(self.lowlink[w]);
        } else if self.on_stack[w] {
          self.lowlink[v] = self.lowlink[v].min(self.indices[w]);
        }
      }

      if self.lowlink[v] == idx {
        let mut component_start = self.stack.len();
        for i in (0..self.stack.len()).rev() {
          let w = self.stack[i];
          self.on_stack[w] = false;
          component_start = i;
          if w == v {
            break;
          }
        }
        let mut scc_safe = 0u64;
        for &u in &self.stack[component_start..] {
          scc_safe = scc_safe.max(self.local_safe[u]);
          for &child in &self.edges[u] {
            scc_safe = scc_safe.max(self.result[child]);
          }
        }
        for &u in &self.stack[component_start..] {
          self.result[u] = scc_safe;
        }
        self.stack.truncate(component_start);
      }
    }
  }

  let mut state = Tarjan {
    local_safe,
    edges,
    next_index: 1,
    indices: vec![0; n],
    lowlink: vec![0; n],
    on_stack: vec![false; n],
    stack: Vec::new(),
    result: vec![0; n],
  };

  for v in 0..n {
    if state.indices[v] == 0 {
      state.strongconnect(v);
    }
  }
  state.result
}
