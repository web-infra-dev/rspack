//! Solve the importer graph in dependency order. Each row lists the factories
//! that must agree before its module can surrender its own factory.
//! This solver works on both the common graph and the expanded runtime graph.

use super::{Vertex, VertexList};

pub(super) const UNASSIGNED: Vertex = Vertex::MAX;

pub(super) fn assign_owners(
  importers: &[VertexList],
  can_host: &dyn Fn(Vertex) -> bool,
) -> Vec<Vertex> {
  let mut owners = vec![UNASSIGNED; importers.len()];
  for (vertex, row) in importers.iter().enumerate() {
    if row.is_empty() {
      owners[vertex] = vertex as Vertex;
    }
  }
  resolve_owners(importers, &mut owners, can_host);
  owners
}

/// Keep pinned roots and unaffected groups intact when resolving new boundaries.
pub(super) fn resolve_owners(
  importers: &[VertexList],
  owners: &mut [Vertex],
  can_host: &dyn Fn(Vertex) -> bool,
) {
  // Preorder usually places importers first. Allocate DFS scratch space only
  // if this linear pass encounters a forward reference or a cycle.
  let mut first_unresolved = None;
  for vertex in 0..importers.len() {
    if !try_inherit_owner(vertex as Vertex, importers, owners, can_host) {
      first_unresolved.get_or_insert(vertex);
    }
  }
  let Some(start) = first_unresolved else {
    return;
  };
  resolve_components(start, importers, owners, can_host);
}

#[inline]
fn try_inherit_owner(
  vertex: Vertex,
  importers: &[VertexList],
  owners: &mut [Vertex],
  can_host: &dyn Fn(Vertex) -> bool,
) -> bool {
  let index = vertex as usize;
  if owners[index] != UNASSIGNED {
    return true;
  }
  let mut parents = importers[index]
    .iter()
    .map(|&importer| owners[importer as usize]);
  let owner = parents.next().expect("empty rows are pinned");
  if owner == UNASSIGNED {
    return false;
  }
  let mut unanimous = true;
  for parent in parents {
    if parent == UNASSIGNED {
      return false;
    }
    unanimous &= parent == owner;
  }
  owners[index] = if unanimous && can_host(owner) {
    owner
  } else {
    vertex
  };
  true
}

// Tarjan closes importer components before their dependencies. Explicit DFS
// frames keep arbitrarily deep module chains off the call stack.
fn resolve_components(
  start: usize,
  importers: &[VertexList],
  owners: &mut [Vertex],
  can_host: &dyn Fn(Vertex) -> bool,
) {
  let mut discovery = vec![0u32; importers.len()];
  let mut low = vec![0u32; importers.len()];
  let mut active = Vec::<Vertex>::new();
  let mut frames = Vec::<(u32, u32)>::new();
  for start in start..importers.len() {
    if try_inherit_owner(start as u32, importers, owners, can_host) {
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
          if !try_inherit_owner(p, importers, owners, can_host) {
            frames.push((p, 0));
          }
        } else if owners[importer] == UNASSIGNED {
          low[v] = low[v].min(discovery[importer]);
        }
        continue;
      }
      frames.pop();
      if let Some(&(caller, _)) = frames.last() {
        low[caller as usize] = low[caller as usize].min(low[v]);
      }
      if low[v] != discovery[v] {
        continue;
      }

      let first = discovery[v] as usize - 1;
      assign_component(&active[first..], importers, owners, can_host, &mut low);
      active.truncate(first);
    }
  }
}

fn assign_component(
  members: &[Vertex],
  importers: &[VertexList],
  owners: &mut [Vertex],
  can_host: &dyn Fn(Vertex) -> bool,
  scratch: &mut [u32],
) {
  // At component closure the only unresolved edges are internal.
  let mut external = members
    .iter()
    .flat_map(|&member| &importers[member as usize])
    .map(|&parent| owners[parent as usize])
    .filter(|&owner| owner != UNASSIGNED);
  if let Some(root) = external.next()
    && can_host(root)
    && external.all(|owner| owner == root)
  {
    for &member in members {
      owners[member as usize] = root;
    }
    return;
  }

  // Identify public entries before pinning any of them. Otherwise an
  // internal edge to a newly pinned member would appear external.
  let entries: VertexList = members
    .iter()
    .copied()
    .filter(|&member| {
      importers[member as usize]
        .iter()
        .any(|&parent| owners[parent as usize] != UNASSIGNED)
    })
    .collect();
  if let [entry] = entries.as_slice()
    && can_host(*entry)
  {
    for &member in members {
      owners[member as usize] = *entry;
    }
  } else if entries.is_empty() || entries.len() == members.len() {
    for &member in members {
      owners[member as usize] = member;
    }
  } else {
    for entry in entries {
      owners[entry as usize] = entry;
    }
    // Low-link slots of this closed component can now hold local indices.
    assign_private_cycle_roots(members, importers, owners, can_host, scratch);
  }
}

// A private member belongs to an entry if every path from outside the SCC
// passes through that entry. Find the immediate dominators of the import
// graph with a virtual root above the public members (Lengauer–Tarjan).
// This is also needed when the sole entry cannot itself host a group.
fn assign_private_cycle_roots(
  members: &[Vertex],
  importers: &[VertexList],
  owners: &mut [Vertex],
  can_host: &dyn Fn(Vertex) -> bool,
  index: &mut [u32],
) {
  // Build forward edges only for private members. All their importers
  // are inside this component. Public members keep their own factories.
  let mut imports = vec![VertexList::new(); members.len()];
  for (i, &m) in members.iter().enumerate() {
    index[m as usize] = i as u32;
  }
  let mut stack = Vec::new();
  for &m in members {
    if owners[m as usize] != UNASSIGNED {
      stack.push((m, 1));
    } else {
      for &p in &importers[m as usize] {
        imports[index[p as usize] as usize].push(m);
      }
    }
  }

  // Number vertices in DFS preorder. 0 means unlinked, 1 is the virtual root.
  let mut order = vec![UNASSIGNED; 2];
  let mut parent = vec![0; 2];
  let mut seen = vec![false; members.len()];
  while let Some((m, p)) = stack.pop() {
    let local = index[m as usize] as usize;
    if std::mem::replace(&mut seen[local], true) {
      continue;
    }
    let i = order.len();
    order.push(m);
    parent.push(p);
    stack.extend(imports[local].iter().map(|&child| (child, i)));
  }
  let n = order.len();
  debug_assert_eq!(n, members.len() + 2);
  for (i, &m) in order.iter().enumerate().skip(2) {
    index[m as usize] = i as u32;
  }

  // Path compression keeps the smallest semidominator on the path to
  // the first unprocessed ancestor. Use an explicit stack for deep graphs.
  let mut semi: Vec<_> = (0..n).collect();
  let mut label = semi.clone();
  let mut ancestor = vec![0usize; n];
  let mut path = Vec::new();
  let mut eval = |v: usize, semi: &[usize], ancestor: &mut [usize]| {
    let mut w = v;
    while ancestor[ancestor[w]] != 0 {
      path.push(w);
      w = ancestor[w];
    }
    while let Some(w) = path.pop() {
      let p = ancestor[w];
      if semi[label[p]] < semi[label[w]] {
        label[w] = label[p];
      }
      ancestor[w] = ancestor[p];
    }
    label[v]
  };

  let mut buckets = vec![VertexList::new(); n];
  let mut dominator = vec![0; n];
  for i in (2..n).rev() {
    if parent[i] == 1 {
      semi[i] = 1;
    } else {
      for &p in &importers[order[i] as usize] {
        let u = eval(index[p as usize] as usize, &semi, &mut ancestor);
        semi[i] = semi[i].min(semi[u]);
      }
    }
    buckets[semi[i]].push(i as u32);
    let p = parent[i];
    ancestor[i] = p;
    // Every path from p to a waiting descendant is now linked.
    for v in buckets[p].drain(..) {
      let v = v as usize;
      let u = eval(v, &semi, &mut ancestor);
      dominator[v] = if semi[u] < semi[v] { u } else { p };
    }
  }
  // Resolve provisional dominators in preorder and inherit the outermost
  // eligible factory. Children of the virtual root remain independent.
  for i in 2..n {
    if dominator[i] != semi[i] {
      dominator[i] = dominator[dominator[i]];
    }
    debug_assert!((1..i).contains(&dominator[i]));
    let m = order[i];
    let mut owner = m;
    if dominator[i] != 1 {
      let candidate = owners[order[dominator[i]] as usize];
      if can_host(candidate) {
        owner = candidate;
      }
    }
    owners[m as usize] = owner;
  }
}
