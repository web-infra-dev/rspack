use rspack_collections::IdentifierMap;
use rspack_core::ModuleIdentifier;

use super::ModuleGroupMap;
use crate::common::ModuleChunkMap;

const END: u32 = u32::MAX;

struct Posting {
  group: u32,
  next: u32,
}

/// Membership can only shrink within a priority. The lists therefore remain
/// conservative even when a candidate loses modules or is retried.
pub(super) struct ModuleGroupIndex<'a> {
  module_indices: &'a IdentifierMap<usize>,
  heads: Vec<u32>,
  postings: Vec<Posting>,
  // Postings refer to stable IDs. Ranking and cleanup use current map slots.
  ids: Vec<u32>,
  slots: Vec<u32>,
  candidates: Vec<usize>,
}

impl<'a> ModuleGroupIndex<'a> {
  pub fn new(
    groups: &ModuleGroupMap,
    module_indices: &'a IdentifierMap<usize>,
    initial_len: usize,
  ) -> Option<Self> {
    let len = groups.len();
    // Scanning is cheap for small queues or queues already collapsing after
    // one placement. Avoid allocating a module-sized table for a small subset.
    if len < 32 || len < initial_len - initial_len / 4 {
      return None;
    }
    // Bound construction by a fraction of the possible pair checks, with
    // a linear cap for large priorities (at most 64 postings per group on average).
    let budget = len.saturating_mul(len.min(256)) / 4;
    if module_indices.len() > budget {
      return None;
    }
    let entries = groups.values().map(|g| g.modules.len()).sum::<usize>();
    if entries > budget || entries >= END as usize {
      return None;
    }

    let mut heads = vec![END; module_indices.len()];
    let mut postings = Vec::with_capacity(entries);
    for (id, group) in groups.values().enumerate() {
      for module in &group.modules {
        let head = &mut heads[module_indices[module]];
        let next = std::mem::replace(head, postings.len() as u32);
        postings.push(Posting {
          group: id as u32,
          next,
        });
      }
    }
    let ids = (0..len as u32).collect::<Vec<_>>();
    Some(Self {
      module_indices,
      heads,
      postings,
      slots: ids.clone(),
      ids,
      candidates: Vec::new(),
    })
  }

  pub fn swap_remove(&mut self, slot: usize) -> u32 {
    let id = self.ids.swap_remove(slot);
    self.slots[id as usize] = END;
    if let Some(&moved) = self.ids.get(slot) {
      self.slots[moved as usize] = slot as u32;
    }
    id
  }

  pub fn reinsert(&mut self, id: u32) {
    self.slots[id as usize] = self.ids.len() as u32;
    self.ids.push(id);
  }

  pub fn candidates(
    &mut self,
    placed: &ModuleChunkMap,
    groups: &ModuleGroupMap,
    mask: u64,
    parallel_threshold: usize,
  ) -> Option<&[usize]> {
    debug_assert_eq!(self.ids.len(), groups.len());
    self.candidates.clear();
    let mut budget = groups.len().min(parallel_threshold);
    let mut visit = |module: &ModuleIdentifier| {
      let mut head = self.heads[self.module_indices[module]];
      while head != END {
        // A broad placement is cheaper to scan and may benefit from Rayon.
        if budget == 0 {
          return None;
        }
        budget -= 1;
        let posting = &self.postings[head as usize];
        let slot = self.slots[posting.group as usize];
        if slot != END && groups[slot as usize].may_have_chunks_in_mask(mask) {
          self.candidates.push(slot as usize);
        }
        head = posting.next;
      }
      Some(())
    };
    match placed {
      ModuleChunkMap::Shared { modules, .. } => modules.iter().try_for_each(&mut visit)?,
      ModuleChunkMap::ByModule(placements) => placements.keys().try_for_each(&mut visit)?,
    }
    // Match the scan's removal order, including when several modules hit
    // the same group. swap_remove makes that order observable next round.
    self.candidates.sort_unstable();
    self.candidates.dedup();
    Some(&self.candidates)
  }
}
