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

#[derive(Default)]
struct TargetClaim {
  owner: Option<(DirId, InternedPath)>,
  waiting: Vec<(DirId, InternedPath)>,
}

/// Tracks which symlink owns each followed external directory target within a
/// context tree, matching Watchpack's `SymlinkScope` deduplication and handover.
#[derive(Default)]
pub(crate) struct SymlinkScope {
  pub(crate) refs: usize,
  targets: InternedPathMap<TargetClaim>,
}

impl SymlinkScope {
  pub(crate) fn claim_target(
    &mut self,
    parent_dir: DirId,
    entry_path: &InternedPath,
    real_path: &InternedPath,
  ) -> ClaimOutcome {
    self.targets.retain(|target, claim| {
      if target != real_path {
        claim
          .waiting
          .retain(|(d, p)| !(*d == parent_dir && p == entry_path));
      }
      claim.owner.is_some() || !claim.waiting.is_empty()
    });
    let claim = self.targets.entry(real_path.clone()).or_default();
    if let Some((owner_dir, owner_entry)) = &claim.owner
      && (*owner_dir != parent_dir || owner_entry != entry_path)
    {
      if !claim
        .waiting
        .iter()
        .any(|(d, p)| *d == parent_dir && p == entry_path)
      {
        claim.waiting.push((parent_dir, entry_path.clone()));
      }
      return ClaimOutcome::Waiting;
    }

    claim
      .waiting
      .retain(|(d, p)| !(*d == parent_dir && p == entry_path));
    claim.owner = Some((parent_dir, entry_path.clone()));
    ClaimOutcome::Claimed
  }

  pub(crate) fn release_target(
    &mut self,
    real_path: &InternedPath,
    parent_dir: DirId,
    entry_path: &InternedPath,
  ) -> Option<(DirId, InternedPath)> {
    let claim = self.targets.get_mut(real_path)?;
    let owned_by_caller = claim
      .owner
      .as_ref()
      .is_some_and(|(d, p)| *d == parent_dir && p == entry_path);
    if !owned_by_caller {
      return None;
    }
    claim.owner = None;
    let next = if claim.waiting.is_empty() {
      None
    } else {
      Some(claim.waiting.remove(0))
    };
    if claim.waiting.is_empty() {
      self.targets.remove(real_path);
    }
    next
  }

  pub(crate) fn forget_waiting(&mut self, dir: DirId, entry_path: Option<&InternedPath>) {
    self.targets.retain(|_, claim| {
      claim
        .waiting
        .retain(|(d, p)| !(*d == dir && entry_path.is_none_or(|entry| p == entry)));
      claim.owner.is_some() || !claim.waiting.is_empty()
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

/// Collects `DirId`s reachable from active external subscriptions.
/// When `include_symlink_edges` is `false`, only active non-symlink `NestedChild` edges are walked.
#[inline(never)]
pub(crate) fn collect_reachable_dirs(
  dirs: &SlotMap<DirId, DirNode>,
  subs: &SlotMap<SubId, Subscription>,
  include_symlink_edges: bool,
) -> FxHashSet<DirId> {
  let mut visited = FxHashSet::default();
  let mut queue = VecDeque::new();

  for sub in subs.values() {
    let keep = if include_symlink_edges {
      !sub.closed
    } else {
      sub.is_active()
    };
    if !keep {
      continue;
    }
    if matches!(
      sub.consumer,
      SubConsumer::ExternalEntry { .. } | SubConsumer::ExternalDir { .. }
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
      if let ChildDirState::Nested {
        sub,
        followed_real_path,
      } = child
        && (include_symlink_edges || followed_real_path.is_none())
        && let Some(sub) = subs.get(*sub)
        && (if include_symlink_edges {
          !sub.closed
        } else {
          sub.is_active() && dirs.contains_key(sub.dir)
        })
        && visited.insert(sub.dir)
      {
        queue.push_back(sub.dir);
      }
    }
    if include_symlink_edges {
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
  }

  visited
}

/// Scheme A root-reachability Mark-Sweep GC: collects any `DirId` unreachable from
/// active `ExternalEntry` / `ExternalDir` roots (e.g. disconnected mutual symlink cycles).
pub(crate) fn collect_unreachable_dirs(
  dirs: &SlotMap<DirId, DirNode>,
  subs: &SlotMap<SubId, Subscription>,
) -> Vec<DirId> {
  let visited = collect_reachable_dirs(dirs, subs, true);
  let mut unreachable = Vec::new();
  for dir_id in dirs.keys() {
    if !visited.contains(&dir_id) {
      unreachable.push(dir_id);
    }
  }
  unreachable
}

const TARJAN_ON_STACK_BIT: u64 = 1 << 63;
const TARJAN_INDEX_MASK: u64 = 0x7fff_ffff;

fn pack_tarjan(index: u32, lowlink: u32, on_stack: bool) -> u64 {
  ((index as u64) << 32) | (lowlink as u64) | if on_stack { TARJAN_ON_STACK_BIT } else { 0 }
}

fn tarjan_index(packed: u64) -> u32 {
  ((packed >> 32) & TARJAN_INDEX_MASK) as u32
}

fn tarjan_lowlink(packed: u64) -> u32 {
  packed as u32
}

fn tarjan_on_stack(packed: u64) -> bool {
  (packed & TARJAN_ON_STACK_BIT) != 0
}

/// Scheme A Tarjan SCC safe-time aggregation over `NestedChild` edges.
/// Tarjan outputs SCCs in reverse topological order, so a single pass propagates
/// descendant `safe_time`s and equates all nodes inside a mutual cycle.
#[inline(never)]
pub(crate) fn compute_scc_safe_times(
  dirs: &SlotMap<DirId, DirNode>,
  subs: &SlotMap<SubId, Subscription>,
  accuracy: u64,
) -> SecondaryMap<DirId, u64> {
  struct Tarjan<'a> {
    dirs: &'a SlotMap<DirId, DirNode>,
    subs: &'a SlotMap<SubId, Subscription>,
    accuracy: u64,
    next_index: u32,
    /// Bit-packed `(on_stack << 63) | (index << 32) | lowlink` per visited `DirId`.
    nodes: SecondaryMap<DirId, u64>,
    stack: Vec<DirId>,
    result: SecondaryMap<DirId, u64>,
  }

  impl Tarjan<'_> {
    fn strongconnect(&mut self, v: DirId) {
      let idx = self.next_index;
      self.next_index += 1;
      self.nodes.insert(v, pack_tarjan(idx, idx, true));
      self.stack.push(v);

      let dw = &self.dirs[v];
      if dw.nested_watching {
        for child in dw.directories.values() {
          if let ChildDirState::Nested { sub, .. } = child
            && let Some(sub_rec) = self.subs.get(*sub)
            && sub_rec.is_active()
            && self.dirs.contains_key(sub_rec.dir)
          {
            let w = sub_rec.dir;
            if let Some(&packed_w) = self.nodes.get(w) {
              if tarjan_on_stack(packed_w) {
                let idx_w = tarjan_index(packed_w);
                let packed_v = self.nodes[v];
                if idx_w < tarjan_lowlink(packed_v) {
                  self.nodes[v] = pack_tarjan(idx, idx_w, true);
                }
              }
            } else {
              self.strongconnect(w);
              let low_w = tarjan_lowlink(self.nodes[w]);
              let packed_v = self.nodes[v];
              if low_w < tarjan_lowlink(packed_v) {
                self.nodes[v] = pack_tarjan(idx, low_w, true);
              }
            }
          }
        }
      }

      if tarjan_lowlink(self.nodes[v]) == idx {
        let mut component = Vec::new();
        while let Some(w) = self.stack.pop() {
          self.nodes[w] &= !TARJAN_ON_STACK_BIT;
          component.push(w);
          if w == v {
            break;
          }
        }

        let mut scc_safe = 0u64;
        for &u in &component {
          scc_safe = scc_safe.max(self.dirs[u].local_safe_time_with(self.accuracy));
          let node = &self.dirs[u];
          if node.nested_watching {
            for child in node.directories.values() {
              if let ChildDirState::Nested { sub, .. } = child
                && let Some(sub_rec) = self.subs.get(*sub)
                && sub_rec.is_active()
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
    accuracy,
    next_index: 1,
    nodes: SecondaryMap::new(),
    stack: Vec::new(),
    result: SecondaryMap::new(),
  };

  for dir_id in dirs.keys() {
    if !state.nodes.contains_key(dir_id) {
      state.strongconnect(dir_id);
    }
  }
  state.result
}
