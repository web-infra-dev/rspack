use std::{
  collections::VecDeque,
  sync::{Arc, RwLock},
};

use rspack_paths::{AssertUtf8, InternedPath, InternedPathMap, InternedPathSet};
use rspack_util::fx_hash::{FxHashMap, FxHashSet};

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

/// Tracks which symlink owns each followed external directory target within a
/// context tree, matching Watchpack's `SymlinkScope` deduplication and handover.
#[derive(Default)]
pub(crate) struct SymlinkScope {
  owners: InternedPathMap<(InternedPath, InternedPath)>,
  waiting: InternedPathMap<Vec<(InternedPath, InternedPath)>>,
}

impl SymlinkScope {
  pub(crate) fn is_empty(&self) -> bool {
    self.owners.is_empty() && self.waiting.is_empty()
  }

  pub(crate) fn claim_target(
    &mut self,
    parent_dir: &InternedPath,
    entry_path: &InternedPath,
    real_path: &InternedPath,
  ) -> ClaimOutcome {
    if let Some((owner_dir, owner_entry)) = self.owners.get(real_path)
      && (owner_dir != parent_dir || owner_entry != entry_path)
    {
      let queue = self.waiting.entry(real_path.clone()).or_default();
      if !queue
        .iter()
        .any(|(d, p)| d == parent_dir && p == entry_path)
      {
        queue.push((parent_dir.clone(), entry_path.clone()));
      }
      return ClaimOutcome::Waiting;
    }

    if let Some(queue) = self.waiting.get_mut(real_path) {
      queue.retain(|(d, p)| !(d == parent_dir && p == entry_path));
      if queue.is_empty() {
        self.waiting.remove(real_path);
      }
    }
    self
      .owners
      .insert(real_path.clone(), (parent_dir.clone(), entry_path.clone()));
    ClaimOutcome::Claimed
  }

  pub(crate) fn release_target(
    &mut self,
    real_path: &InternedPath,
    parent_dir: &InternedPath,
    entry_path: &InternedPath,
  ) -> Option<(InternedPath, InternedPath)> {
    let owned_by_caller = self
      .owners
      .get(real_path)
      .is_some_and(|(d, p)| d == parent_dir && p == entry_path);
    if !owned_by_caller {
      return None;
    }
    self.owners.remove(real_path);
    self.pop_waiting(real_path)
  }

  pub(crate) fn pop_waiting(
    &mut self,
    real_path: &InternedPath,
  ) -> Option<(InternedPath, InternedPath)> {
    let queue = self.waiting.get_mut(real_path)?;
    if queue.is_empty() {
      self.waiting.remove(real_path);
      return None;
    }
    let next = queue.remove(0);
    if queue.is_empty() {
      self.waiting.remove(real_path);
    }
    Some(next)
  }

  pub(crate) fn forget_waiting_for_dir(&mut self, dir: &InternedPath) {
    self.waiting.retain(|_, queue| {
      queue.retain(|(d, _)| d != dir);
      !queue.is_empty()
    });
  }

  pub(crate) fn forget_waiting_entry(&mut self, dir: &InternedPath, entry_path: &InternedPath) {
    self.waiting.retain(|_, queue| {
      queue.retain(|(d, p)| !(d == dir && p == entry_path));
      !queue.is_empty()
    });
  }
}

#[derive(Default)]
struct SymlinkScopesInner {
  next_id: ScopeId,
  scopes: FxHashMap<ScopeId, SymlinkScope>,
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
  pub(crate) fn create_scope(&self) -> ScopeId {
    let mut inner = self.inner.write().expect("symlink_scopes poisoned");
    inner.next_id += 1;
    let id = inner.next_id;
    inner.scopes.insert(id, SymlinkScope::default());
    id
  }

  pub(crate) fn contains(&self, id: ScopeId) -> bool {
    self
      .inner
      .read()
      .expect("symlink_scopes poisoned")
      .scopes
      .contains_key(&id)
  }

  pub(crate) fn is_empty(&self) -> bool {
    self
      .inner
      .read()
      .expect("symlink_scopes poisoned")
      .scopes
      .is_empty()
  }

  pub(crate) fn claim_target(
    &self,
    id: ScopeId,
    parent_dir: &InternedPath,
    entry_path: &InternedPath,
    real_path: &InternedPath,
  ) -> ClaimOutcome {
    let mut inner = self.inner.write().expect("symlink_scopes poisoned");
    let scope = inner.scopes.entry(id).or_default();
    scope.claim_target(parent_dir, entry_path, real_path)
  }

  pub(crate) fn release_target(
    &self,
    id: ScopeId,
    real_path: &InternedPath,
    parent_dir: &InternedPath,
    entry_path: &InternedPath,
  ) -> Option<(InternedPath, InternedPath)> {
    let mut inner = self.inner.write().expect("symlink_scopes poisoned");
    let next = inner
      .scopes
      .get_mut(&id)
      .and_then(|s| s.release_target(real_path, parent_dir, entry_path));
    if inner.scopes.get(&id).is_some_and(SymlinkScope::is_empty) {
      inner.scopes.remove(&id);
    }
    next
  }

  pub(crate) fn pop_waiting(
    &self,
    id: ScopeId,
    real_path: &InternedPath,
  ) -> Option<(InternedPath, InternedPath)> {
    let mut inner = self.inner.write().expect("symlink_scopes poisoned");
    let next = inner
      .scopes
      .get_mut(&id)
      .and_then(|s| s.pop_waiting(real_path));
    if inner.scopes.get(&id).is_some_and(SymlinkScope::is_empty) {
      inner.scopes.remove(&id);
    }
    next
  }

  pub(crate) fn forget_waiting_for_dir(&self, id: ScopeId, dir: &InternedPath) {
    let mut inner = self.inner.write().expect("symlink_scopes poisoned");
    if let Some(scope) = inner.scopes.get_mut(&id) {
      scope.forget_waiting_for_dir(dir);
      if scope.is_empty() {
        inner.scopes.remove(&id);
      }
    }
  }

  pub(crate) fn forget_waiting_entry(
    &self,
    id: ScopeId,
    dir: &InternedPath,
    entry_path: &InternedPath,
  ) {
    let mut inner = self.inner.write().expect("symlink_scopes poisoned");
    if let Some(scope) = inner.scopes.get_mut(&id) {
      scope.forget_waiting_entry(dir, entry_path);
      if scope.is_empty() {
        inner.scopes.remove(&id);
      }
    }
  }

  pub(crate) fn snapshot_edges(&self) -> ScopeEdgeSnapshot {
    let inner = self.inner.read().expect("symlink_scopes poisoned");
    let mut owners = Vec::new();
    let mut waiting = Vec::new();
    for scope in inner.scopes.values() {
      for (real_path, (parent_dir, entry_path)) in &scope.owners {
        owners.push((parent_dir.clone(), entry_path.clone(), real_path.clone()));
      }
      for (real_path, queue) in &scope.waiting {
        for (parent_dir, entry_path) in queue {
          waiting.push((parent_dir.clone(), entry_path.clone(), real_path.clone()));
        }
      }
    }
    (owners, waiting)
  }

  pub(crate) fn clear(&self) {
    self
      .inner
      .write()
      .expect("symlink_scopes poisoned")
      .scopes
      .clear();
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
pub(crate) fn collect_unreachable_dirs(manager: &WatcherManager) -> Vec<InternedPath> {
  let mut edges: FxHashMap<InternedPath, Vec<InternedPath>> =
    FxHashMap::with_capacity_and_hasher(manager.directories.len(), Default::default());
  let mut visited = InternedPathSet::default();
  let mut queue = VecDeque::new();

  for entry in manager.directories.iter() {
    let dir = entry.key().clone();
    let dw = entry.value();
    let mut neighbors = Vec::new();
    if dw.nested_watching {
      neighbors.extend(dw.nested_child_dirs());
      neighbors.extend(dw.followed_dir_symlinks.values().cloned());
    }
    if let Some(links) = &dw.links {
      neighbors.extend(links.watch_dirs());
    }
    if dw.is_watching_parent()
      && let Some(parent) = owner_path(&dw.path)
    {
      neighbors.push(parent);
    }
    let is_root = dw.has_explicit_directory_sub()
      || !dw.entry_subscribers().is_empty()
      || (!dw.has_any_owner() && dw.has_observed_activity());
    if is_root && visited.insert(dir.clone()) {
      queue.push_back(dir.clone());
    }
    edges.insert(dir, neighbors);
  }

  while let Some(dir) = queue.pop_front() {
    if let Some(neighbors) = edges.get(&dir) {
      for next in neighbors {
        if edges.contains_key(next) && visited.insert(next.clone()) {
          queue.push_back(next.clone());
        }
      }
    }
  }

  edges
    .into_keys()
    .filter(|dir| !visited.contains(dir))
    .collect()
}

/// Scheme A Tarjan SCC safe-time aggregation over `NestedChild` and followed
/// symlink edges. Tarjan outputs SCCs in reverse topological order, so a single
/// pass propagates descendant `safe_time`s and equates all nodes inside a mutual cycle.
pub(crate) fn compute_scc_safe_times(
  nodes: &FxHashMap<InternedPath, (u64, Vec<InternedPath>)>,
) -> FxHashMap<InternedPath, u64> {
  struct Tarjan<'a> {
    nodes: &'a FxHashMap<InternedPath, (u64, Vec<InternedPath>)>,
    next_index: u32,
    indices: FxHashMap<InternedPath, u32>,
    lowlink: FxHashMap<InternedPath, u32>,
    on_stack: FxHashSet<InternedPath>,
    stack: Vec<InternedPath>,
    result: FxHashMap<InternedPath, u64>,
  }

  impl Tarjan<'_> {
    fn strongconnect(&mut self, v: InternedPath) {
      let idx = self.next_index;
      self.next_index += 1;
      self.indices.insert(v.clone(), idx);
      self.lowlink.insert(v.clone(), idx);
      self.stack.push(v.clone());
      self.on_stack.insert(v.clone());

      let neighbors = self
        .nodes
        .get(&v)
        .map_or(&[][..], |(_, children)| children.as_slice());

      for w in neighbors {
        if !self.nodes.contains_key(w) {
          continue;
        }
        if !self.indices.contains_key(w) {
          self.strongconnect(w.clone());
          let low_w = self.lowlink[w];
          let low_v = self.lowlink[&v];
          if low_w < low_v {
            self.lowlink.insert(v.clone(), low_w);
          }
        } else if self.on_stack.contains(w) {
          let idx_w = self.indices[w];
          let low_v = self.lowlink[&v];
          if idx_w < low_v {
            self.lowlink.insert(v.clone(), idx_w);
          }
        }
      }

      if self.lowlink[&v] == idx {
        let mut component = Vec::new();
        while let Some(w) = self.stack.pop() {
          self.on_stack.remove(&w);
          let done = w == v;
          component.push(w);
          if done {
            break;
          }
        }

        let mut scc_safe = 0u64;
        for u in &component {
          if let Some((local_safe, children)) = self.nodes.get(u) {
            scc_safe = scc_safe.max(*local_safe);
            for child in children {
              if let Some(&child_safe) = self.result.get(child) {
                scc_safe = scc_safe.max(child_safe);
              }
            }
          }
        }
        for u in component {
          self.result.insert(u, scc_safe);
        }
      }
    }
  }

  let mut state = Tarjan {
    nodes,
    next_index: 1,
    indices: FxHashMap::with_capacity_and_hasher(nodes.len(), Default::default()),
    lowlink: FxHashMap::with_capacity_and_hasher(nodes.len(), Default::default()),
    on_stack: FxHashSet::default(),
    stack: Vec::new(),
    result: FxHashMap::with_capacity_and_hasher(nodes.len(), Default::default()),
  };

  for dir in nodes.keys() {
    if !state.indices.contains_key(dir) {
      state.strongconnect(dir.clone());
    }
  }
  state.result
}
