use std::collections::VecDeque;

use rspack_paths::{InternedPath, InternedPathMap};
use rspack_util::fx_hash::FxHashSet;
use slotmap::{SecondaryMap, SlotMap};

use super::{
  dir_node::{ChildDirState, DirNode, FileLinkTarget},
  types::{DirId, SubConsumer, SubId, Subscription},
};

pub(crate) enum ClaimOutcome {
  Claimed,
  Waiting,
}

/// Tracks which symlink owns each followed external directory target within a
/// context tree, matching Watchpack's `SymlinkScope` deduplication and handover.
#[derive(Default)]
pub(crate) struct SymlinkScope {
  owners: InternedPathMap<(DirId, InternedPath)>,
  waiting: InternedPathMap<Vec<(DirId, InternedPath)>>,
}

impl SymlinkScope {
  pub(crate) fn owners(&self) -> impl Iterator<Item = (&InternedPath, &(DirId, InternedPath))> {
    self.owners.iter()
  }

  pub(crate) fn waiting(
    &self,
  ) -> impl Iterator<Item = (&InternedPath, &Vec<(DirId, InternedPath)>)> {
    self.waiting.iter()
  }

  pub(crate) fn claim_target(
    &mut self,
    parent_dir: DirId,
    entry_path: &InternedPath,
    real_path: &InternedPath,
  ) -> ClaimOutcome {
    if let Some((owner_dir, owner_entry)) = self.owners.get(real_path)
      && (*owner_dir != parent_dir || owner_entry != entry_path)
    {
      let queue = self.waiting.entry(real_path.clone()).or_default();
      if !queue
        .iter()
        .any(|(d, p)| *d == parent_dir && p == entry_path)
      {
        queue.push((parent_dir, entry_path.clone()));
      }
      return ClaimOutcome::Waiting;
    }

    if let Some(queue) = self.waiting.get_mut(real_path) {
      queue.retain(|(d, p)| !(*d == parent_dir && p == entry_path));
      if queue.is_empty() {
        self.waiting.remove(real_path);
      }
    }
    self
      .owners
      .insert(real_path.clone(), (parent_dir, entry_path.clone()));
    ClaimOutcome::Claimed
  }

  pub(crate) fn release_target(
    &mut self,
    real_path: &InternedPath,
    parent_dir: DirId,
    entry_path: &InternedPath,
  ) -> Option<(DirId, InternedPath)> {
    let owned_by_caller = self
      .owners
      .get(real_path)
      .is_some_and(|(d, p)| *d == parent_dir && p == entry_path);
    if !owned_by_caller {
      return None;
    }
    self.owners.remove(real_path);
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

  pub(crate) fn forget_waiting_for_dir(&mut self, dir: DirId) {
    self.waiting.retain(|_, queue| {
      queue.retain(|(d, _)| *d != dir);
      !queue.is_empty()
    });
  }

  pub(crate) fn forget_waiting_entry(&mut self, dir: DirId, entry_path: &InternedPath) {
    self.waiting.retain(|_, queue| {
      queue.retain(|(d, p)| !(*d == dir && p == entry_path));
      !queue.is_empty()
    });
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

/// Scheme A root-reachability Mark-Sweep GC: collects any `DirId` unreachable from
/// active `ExternalEntry` / `ExternalDir` roots (e.g. disconnected mutual symlink cycles).
pub(crate) fn collect_unreachable_dirs(
  dirs: &SlotMap<DirId, DirNode>,
  subs: &SlotMap<SubId, Subscription>,
) -> Vec<DirId> {
  let mut visited = FxHashSet::default();
  let mut queue = VecDeque::new();

  for sub in subs.values() {
    if sub.closed {
      continue;
    }
    if matches!(
      sub.consumer,
      SubConsumer::ExternalEntry { .. }
        | SubConsumer::ExternalDir { .. }
        | SubConsumer::MissingDir { .. }
    ) && dirs.contains_key(sub.dir)
      && visited.insert(sub.dir)
    {
      queue.push_back(sub.dir);
    }
  }

  while let Some(dir_id) = queue.pop_front() {
    let Some(dw) = dirs.get(dir_id) else {
      continue;
    };
    for child in dw.directories.values() {
      if let ChildDirState::Nested { sub, .. } = child
        && let Some(sub) = subs.get(*sub)
        && !sub.closed
        && visited.insert(sub.dir)
      {
        queue.push_back(sub.dir);
      }
    }
    for binding in dw.symlink_file_targets.values() {
      if let FileLinkTarget::Watched { sub, .. } = binding.target
        && let Some(sub) = subs.get(sub)
        && !sub.closed
        && visited.insert(sub.dir)
      {
        queue.push_back(sub.dir);
      }
    }
    if let Some(guard_sub) = dw.parent_guard
      && let Some(sub) = subs.get(guard_sub)
      && !sub.closed
      && visited.insert(sub.dir)
    {
      queue.push_back(sub.dir);
    }
  }

  dirs
    .keys()
    .filter(|dir_id| !visited.contains(dir_id))
    .collect()
}

/// Scheme A Tarjan SCC safe-time aggregation over `NestedChild` edges.
/// Tarjan outputs SCCs in reverse topological order, so a single pass propagates
/// descendant `safe_time`s and equates all nodes inside a mutual cycle.
pub(crate) fn compute_scc_safe_times(
  dirs: &SlotMap<DirId, DirNode>,
  subs: &SlotMap<SubId, Subscription>,
) -> SecondaryMap<DirId, u64> {
  struct Tarjan<'a> {
    dirs: &'a SlotMap<DirId, DirNode>,
    subs: &'a SlotMap<SubId, Subscription>,
    next_index: u32,
    indices: SecondaryMap<DirId, u32>,
    lowlink: SecondaryMap<DirId, u32>,
    on_stack: FxHashSet<DirId>,
    stack: Vec<DirId>,
    result: SecondaryMap<DirId, u64>,
  }

  impl Tarjan<'_> {
    fn strongconnect(&mut self, v: DirId) {
      let idx = self.next_index;
      self.next_index += 1;
      self.indices.insert(v, idx);
      self.lowlink.insert(v, idx);
      self.stack.push(v);
      self.on_stack.insert(v);

      let dw = &self.dirs[v];
      let mut neighbors: Vec<DirId> = Vec::new();
      if dw.nested_watching {
        for child in dw.directories.values() {
          if let ChildDirState::Nested { sub, .. } = child
            && let Some(sub_rec) = self.subs.get(*sub)
            && !sub_rec.closed
            && self.dirs.contains_key(sub_rec.dir)
          {
            neighbors.push(sub_rec.dir);
          }
        }
      }

      for &w in &neighbors {
        if !self.indices.contains_key(w) {
          self.strongconnect(w);
          let low_w = self.lowlink[w];
          if low_w < self.lowlink[v] {
            self.lowlink.insert(v, low_w);
          }
        } else if self.on_stack.contains(&w) {
          let idx_w = self.indices[w];
          if idx_w < self.lowlink[v] {
            self.lowlink.insert(v, idx_w);
          }
        }
      }

      if self.lowlink[v] == idx {
        let mut component = Vec::new();
        while let Some(w) = self.stack.pop() {
          self.on_stack.remove(&w);
          component.push(w);
          if w == v {
            break;
          }
        }

        let mut scc_safe = 0u64;
        for &u in &component {
          scc_safe = scc_safe.max(self.dirs[u].local_safe_time());
          let node = &self.dirs[u];
          if node.nested_watching {
            for child in node.directories.values() {
              if let ChildDirState::Nested { sub, .. } = child
                && let Some(sub_rec) = self.subs.get(*sub)
                && !sub_rec.closed
                && let Some(&child_safe) = self.result.get(sub_rec.dir)
              {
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
    dirs,
    subs,
    next_index: 1,
    indices: SecondaryMap::new(),
    lowlink: SecondaryMap::new(),
    on_stack: FxHashSet::default(),
    stack: Vec::new(),
    result: SecondaryMap::new(),
  };

  for dir_id in dirs.keys() {
    if !state.indices.contains_key(dir_id) {
      state.strongconnect(dir_id);
    }
  }
  state.result
}
