use super::ModuleGroupMap;
use crate::{
  common::ModuleSizes,
  module_group::{ModuleGroup, ModuleGroupKey, compare_entries},
};

// Leaves are current IndexMap slots. Internal nodes store the winning slot
// for a contiguous range, or one of these two sentinels.
const DIRTY: usize = usize::MAX;
const EMPTY: usize = usize::MAX - 1;
const MIN_GROUPS: usize = 64;

pub(super) enum GroupRanking {
  Pending(usize),
  Scan,
  Tournament(Vec<usize>),
}

impl GroupRanking {
  pub fn pop_best(
    &mut self,
    groups: &mut ModuleGroupMap,
    sizes: &ModuleSizes,
  ) -> Option<(ModuleGroupKey, ModuleGroup)> {
    // Wait for the first removal, which often changes every group. Check
    // here since a winner rejected by request limits skips cleanup entirely.
    if let Self::Pending(initial) = *self
      && groups.len() < initial
    {
      *self = if groups.len() >= MIN_GROUPS && groups.len() >= initial - initial / 4 {
        Self::Tournament(vec![DIRTY; groups.len().next_power_of_two()])
      } else {
        Self::Scan
      };
    }
    if let Self::Tournament(nodes) = self {
      if let Some(best) = winner(nodes, 1, groups, sizes) {
        if best == EMPTY {
          return None;
        }
        self.removed(best, groups.len() - 1);
        return groups.swap_remove_index(best);
      }
      // An unordered size comparison needs the original left-to-right scan.
      *self = Self::Scan;
    }
    let best = scan(groups, sizes)?;
    groups.swap_remove_index(best)
  }

  // If most paths would need to be recomputed, use the linear scan for
  // the rest of this priority.
  pub fn use_scan(&mut self) {
    *self = Self::Scan;
  }

  pub fn changed(&mut self, slot: usize) {
    if let Self::Tournament(nodes) = self {
      let mut node = (nodes.len() + slot) / 2;
      while node != 0 && nodes[node] != DIRTY {
        nodes[node] = DIRTY;
        node /= 2;
      }
    }
  }

  pub fn removed(&mut self, slot: usize, last: usize) {
    // swap_remove moves the last group to the vacated slot. A minRemainingSize
    // retry appends at the old tail before the next pop, so it is dirty too.
    self.changed(slot);
    if slot != last {
      self.changed(last);
    }
  }
}

// Recompute a shared ancestor only once, after all updates and removals.
// Implicit leaves read the final group and its current eligibility directly.
fn winner(
  nodes: &mut [usize],
  node: usize,
  groups: &mut ModuleGroupMap,
  sizes: &ModuleSizes,
) -> Option<usize> {
  let child = node * 2;
  let (left, right) = if child >= nodes.len() {
    let slot = child - nodes.len();
    let leaf = |i: usize| {
      if i < groups.len() && groups[i].selectable() {
        i
      } else {
        EMPTY
      }
    };
    (leaf(slot), leaf(slot + 1))
  } else {
    let mut subtree = |i: usize| match nodes[i] {
      DIRTY => winner(nodes, i, groups, sizes),
      cached => Some(cached),
    };
    (subtree(child)?, subtree(child + 1)?)
  };

  let best = match (left, right) {
    (EMPTY, _) => right,
    (_, EMPTY) => left,
    _ => {
      let [entry, best] = groups
        .get_disjoint_indices_mut([right, left])
        .expect("subtrees have disjoint slots");
      let diff = compare_entries(entry, best, sizes);
      if diff.is_nan() {
        return None;
      }
      if diff > 0.0 { right } else { left }
    }
  };
  nodes[node] = best;
  Some(best)
}

fn scan(groups: &mut ModuleGroupMap, sizes: &ModuleSizes) -> Option<usize> {
  let mut best = groups.values().position(ModuleGroup::selectable)?;
  for slot in best + 1..groups.len() {
    let [entry, current] = groups
      .get_disjoint_indices_mut([slot, best])
      .expect("entry indices should be valid and unique");
    if entry.1.selectable() && compare_entries(entry, current, sizes) > 0.0 {
      best = slot;
    }
  }
  Some(best)
}
