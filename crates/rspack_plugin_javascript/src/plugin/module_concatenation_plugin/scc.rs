//! Assign a root to each module in a dense graph of module -> importer edges.
//! This pass only sees eligible edges. Chunk and runtime checks live in topological.
use smallvec::SmallVec;

pub(super) type Edges = SmallVec<[u32; 2]>;

// Follow edges towards importers. Tarjan finishes these components before
// the modules they import, so we can assign owners as soon as an SCC closes.
// No reverse adjacency lists, component graph or separate ready queue.
pub(super) fn assign_group_roots(
  importers: &[Edges],
  can_root_cycle: impl Fn(u32) -> bool,
) -> Vec<u32> {
  const UNASSIGNED: u32 = u32::MAX;
  let mut owners = vec![UNASSIGNED; importers.len()];
  let mut discovery = vec![0u32; importers.len()];
  let mut low = vec![0u32; importers.len()];
  let mut active = Vec::<u32>::new();
  // Explicit DFS frames (module, next edge) keep deep chains off the call stack.
  let mut frames = Vec::<(u32, u32)>::new();
  let mut time = 0;
  // If all importers have final owners there can be no unclosed cycle here.
  #[inline]
  fn finish(m: u32, rows: &[Edges], roots: &mut [u32]) -> bool {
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
    roots[i] = owner;
    true
  }
  for start in 0..importers.len() {
    if finish(start as u32, importers, &mut owners) {
      continue;
    }
    frames.push((start as u32, 0));
    while let Some((id, next)) = frames.last_mut() {
      let v = *id as usize;
      if *next == 0 {
        time += 1;
        discovery[v] = time;
        low[v] = time;
        active.push(*id);
      }
      if let Some(&p) = importers[v].get(*next as usize) {
        *next += 1;
        let importer = p as usize;
        if discovery[importer] == 0 {
          if !finish(p, importers, &mut owners) {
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
      let mut owner = external.next().filter(|&root| external.all(|o| o == root));
      // Different groups can still share a cycle through a single public
      // member. Keep its factory and hide the rest of the cycle inside it.
      if owner.is_none() && members.len() > 1 {
        let mut entries = members.iter().copied().filter(|&m| {
          importers[m as usize]
            .iter()
            .any(|&p| owners[p as usize] != UNASSIGNED)
        });
        owner = entries
          .next()
          .filter(|&m| entries.next().is_none() && can_root_cycle(m));
      }
      for &m in members {
        owners[m as usize] = owner.unwrap_or(m);
      }
      active.truncate(first);
    }
  }
  owners
}
