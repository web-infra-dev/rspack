//! Assign a root to each module in a dense graph of module -> importer edges.
//! This pass only sees eligible edges. Chunk and runtime checks live in topological.
use smallvec::SmallVec;

pub(super) type Edges = SmallVec<[u32; 2]>;

// Follow edges towards importers. Tarjan finishes these components before
// the modules they import, so we can assign owners as soon as an SCC closes.
// Share the same traversal code between the global and entry-local graphs.
// Only the check for a potential root differs.
pub(super) fn assign_group_roots(
  importers: &[Edges],
  can_be_root: &dyn Fn(u32) -> bool,
) -> Vec<u32> {
  const UNASSIGNED: u32 = u32::MAX;
  let mut owners = vec![UNASSIGNED; importers.len()];
  let mut discovery = vec![0u32; importers.len()];
  let mut low = vec![0u32; importers.len()];
  let mut active = Vec::<u32>::new();
  // Explicit DFS frames (module, next edge) keep deep chains off the call stack.
  let mut frames = Vec::<(u32, u32)>::new();
  // Only multi-entry cycles need a second pass over their private members.
  let mut revisited: Vec<bool> = Vec::new();
  // If all importers have final owners there can be no unclosed cycle here.
  #[inline]
  fn finish(m: u32, rows: &[Edges], roots: &mut [u32], can_be_root: &dyn Fn(u32) -> bool) -> bool {
    let i = m as usize;
    if roots[i] != UNASSIGNED {
      return true;
    }
    let row = &rows[i];
    let mut owner = m;
    if let Some((&p, tail)) = row.split_first() {
      owner = roots[p as usize];
      if owner == UNASSIGNED {
        return false;
      }
      for &q in tail {
        let o = roots[q as usize];
        if o == UNASSIGNED {
          return false;
        }
        if o != owner {
          owner = m;
        }
      }
    }
    // A dynamic export surface can be hidden inside a group, but cannot
    // host one. Keep the first dependency below such a boundary as a root.
    roots[i] = if owner != m && can_be_root(owner) {
      owner
    } else {
      m
    };
    true
  }
  for start in 0..importers.len() {
    if finish(start as u32, importers, &mut owners, can_be_root) {
      continue;
    }
    frames.push((start as u32, 0));
    while let Some((id, next)) = frames.last_mut() {
      let v = *id as usize;
      if *next == 0 {
        active.push(*id);
        // Only active vertices participate in low-link comparisons.
        discovery[v] = active.len() as u32;
        low[v] = discovery[v];
      }
      if let Some(&p) = importers[v].get(*next as usize) {
        *next += 1;
        let importer = p as usize;
        if discovery[importer] == 0 {
          if !finish(p, importers, &mut owners, can_be_root) {
            frames.push((p, 0));
          }
        } else if owners[importer] == UNASSIGNED {
          low[v] = low[v].min(discovery[importer]);
        }
        continue;
      }
      let id = *id;
      frames.pop();
      if let Some(&(caller, _)) = frames.last() {
        low[caller as usize] = low[caller as usize].min(low[v]);
      }
      if low[v] != discovery[v] {
        continue;
      }

      let first = active
        .iter()
        .rposition(|&m| m == id)
        .expect("active SCC root");
      let members = &active[first..];
      // Only internal edges still have no owner here.
      let mut external = members
        .iter()
        .flat_map(|&m| &importers[m as usize])
        .map(|&p| owners[p as usize])
        .filter(|&o| o != UNASSIGNED);
      let mut owner = external
        .next()
        .filter(|&root| can_be_root(root) && external.all(|o| o == root));
      if owner.is_none() && members.len() > 1 {
        // Find every public member before assigning any owners. An internal
        // edge must not look like another entry just because we visited it first.
        let entries: Edges = members
          .iter()
          .copied()
          .filter(|&m| {
            importers[m as usize]
              .iter()
              .any(|&p| owners[p as usize] != UNASSIGNED)
          })
          .collect();
        if let [entry] = entries.as_slice()
          && can_be_root(*entry)
        {
          owner = Some(*entry);
        } else if !entries.is_empty()
          && entries.len() < members.len()
          && (revisited.is_empty() || !revisited[v])
        {
          // Keep the public factories and resolve the interior against them.
          // Retry the caller's vertex now. Other private members will be
          // reached through an importer edge or by the outer loop. Bound
          // nested cycles to one retry per vertex to retain linear work.
          revisited.resize(importers.len(), false);
          for &entry in &entries {
            owners[entry as usize] = entry;
          }
          for &m in members {
            if owners[m as usize] == UNASSIGNED {
              discovery[m as usize] = 0;
              revisited[m as usize] = true;
            }
          }
          active.truncate(first);
          if owners[v] == UNASSIGNED {
            frames.push((id, 0));
          }
          continue;
        }
      }
      for &m in members {
        owners[m as usize] = owner.unwrap_or(m);
      }
      active.truncate(first);
    }
  }
  owners
}
