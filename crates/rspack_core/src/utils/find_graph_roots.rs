// Port of https://github.com/webpack/webpack/blob/main/lib/util/findGraphRoots.js

use std::{fmt::Debug, hash::Hash};

use rustc_hash::{FxHashMap, FxHashSet};

#[allow(clippy::enum_variant_names)]
#[derive(Clone, Copy)]
enum Marker {
  NoMarker,
  InProgressMarker,
  DoneMarker,
  DoneMaybeRootCycleMarker,
  DoneAndRootMarker,
}

type NodeId = usize;
type CycleId = usize;

struct Cycle {
  pub nodes: FxHashSet<NodeId>,
  pub is_root: bool,
}

impl Cycle {
  fn with_capacity(capacity: usize) -> Self {
    Self {
      nodes: FxHashSet::with_capacity_and_hasher(capacity, Default::default()),
      is_root: false,
    }
  }
}

trait Dependencies: Default + Send {
  fn push(&mut self, node: NodeId);
  fn finish(&mut self);
  fn is_empty(&self) -> bool;
  fn cursor<const REVERSE: bool>(&self) -> usize;
  fn next<const REVERSE: bool>(&self, cursor: &mut usize) -> Option<NodeId>;
  fn as_mask(&self) -> Option<usize> {
    None
  }
}

impl Dependencies for Vec<NodeId> {
  fn push(&mut self, node: NodeId) {
    self.push(node);
  }

  fn finish(&mut self) {
    self.sort_unstable();
    self.dedup();
  }

  fn is_empty(&self) -> bool {
    self.is_empty()
  }

  fn cursor<const REVERSE: bool>(&self) -> usize {
    if REVERSE { self.len() } else { 0 }
  }

  fn next<const REVERSE: bool>(&self, cursor: &mut usize) -> Option<NodeId> {
    if REVERSE {
      if *cursor == 0 {
        return None;
      }
      *cursor -= 1;
      Some(self[*cursor])
    } else {
      let node = *self.get(*cursor)?;
      *cursor += 1;
      Some(node)
    }
  }
}

/// One bit per dense node id; only used if every node id fits in the word.
#[derive(Default)]
struct DependencyMask(usize);

impl Dependencies for DependencyMask {
  fn push(&mut self, node: NodeId) {
    self.0 |= 1 << node;
  }

  fn finish(&mut self) {}

  fn is_empty(&self) -> bool {
    self.0 == 0
  }

  fn as_mask(&self) -> Option<usize> {
    Some(self.0)
  }

  fn cursor<const REVERSE: bool>(&self) -> usize {
    self.0
  }

  fn next<const REVERSE: bool>(&self, cursor: &mut usize) -> Option<NodeId> {
    if *cursor == 0 {
      return None;
    }
    let node = if REVERSE {
      usize::BITS - 1 - cursor.leading_zeros()
    } else {
      cursor.trailing_zeros()
    } as NodeId;
    *cursor ^= 1 << node;
    Some(node)
  }
}

struct Node<T: Hash + Eq + Copy, D: Dependencies> {
  pub item: T,
  pub dependencies: D,
  pub marker: Marker,
  pub cycle: Option<CycleId>,
  pub incoming: usize,
}

impl<T: Hash + Eq + Copy, D: Dependencies> Node<T, D> {
  fn new(item: T) -> Self {
    Self {
      item,
      dependencies: Default::default(),
      marker: Marker::NoMarker,
      incoming: 0,
      cycle: None,
    }
  }
}

struct StackEntry<T> {
  node: T,
  edges: usize,
}

pub fn find_graph_roots<
  Item: Clone + Copy + Debug + PartialEq + Eq + Hash + Send + Sync + Ord + 'static,
>(
  items: Vec<Item>,
  get_dependencies: impl Sync + Fn(Item, &mut dyn FnMut(Item)),
) -> Vec<Item> {
  find_graph_roots_impl::<Item, false>(items, get_dependencies)
}

pub(crate) fn find_sorted_graph_roots<
  Item: Clone + Copy + Debug + PartialEq + Eq + Hash + Send + Sync + Ord + 'static,
>(
  items: Vec<Item>,
  get_dependencies: impl Sync + Fn(Item, &mut dyn FnMut(Item)),
) -> Vec<Item> {
  find_graph_roots_impl::<Item, true>(items, get_dependencies)
}

fn find_graph_roots_impl<
  Item: Clone + Copy + Debug + PartialEq + Eq + Hash + Send + Sync + Ord + 'static,
  const SORTED: bool,
>(
  items: Vec<Item>,
  get_dependencies: impl Sync + Fn(Item, &mut dyn FnMut(Item)),
) -> Vec<Item> {
  // early exit when there is only a single item
  if items.len() <= 1 {
    return items;
  }
  if items.len() <= usize::BITS as usize {
    find_graph_roots_with::<Item, DependencyMask, SORTED>(items, get_dependencies)
  } else {
    find_graph_roots_with::<Item, Vec<NodeId>, SORTED>(items, get_dependencies)
  }
}

fn find_graph_roots_with<
  Item: Clone + Copy + Debug + PartialEq + Eq + Hash + Send + Sync + Ord + 'static,
  D: Dependencies,
  const SORTED: bool,
>(
  items: Vec<Item>,
  get_dependencies: impl Sync + Fn(Item, &mut dyn FnMut(Item)),
) -> Vec<Item> {
  use rayon::prelude::*;
  let mut items = items;
  items.sort_unstable();
  let mut nodes = items
    .into_iter()
    .map(Node::<Item, D>::new)
    .collect::<Vec<_>>();

  let mut cycle_db = Vec::<Cycle>::new();
  let mut item_to_node_id = FxHashMap::with_capacity_and_hasher(nodes.len(), Default::default());
  for (node_id, node) in nodes.iter().enumerate() {
    item_to_node_id.insert(node.item, node_id);
  }

  // grab all the dependencies
  nodes.par_iter_mut().for_each(|node| {
    get_dependencies(node.item, &mut |item| {
      if let Some(node_id) = item_to_node_id.get(&item) {
        node.dependencies.push(*node_id);
      }
    });
    node.dependencies.finish();
  });

  if SORTED && let Some(roots) = forward_roots(&nodes) {
    return roots;
  }

  // Set of current root modules
  // items will be removed if a new reference to it has been found
  let mut roots = FxHashSet::with_capacity_and_hasher(nodes.len(), Default::default());

  let mut stack = Vec::new();

  // For all non-marked nodes
  for select_node in 0..nodes.len() {
    if matches!(nodes[select_node].marker, Marker::NoMarker) {
      if nodes[select_node].dependencies.is_empty() {
        nodes[select_node].marker = Marker::DoneAndRootMarker;
        roots.insert(select_node);
        continue;
      }

      // deep-walk all referenced modules
      // in a non-recursive way

      // start by entering the selected node
      nodes[select_node].marker = Marker::InProgressMarker;

      // keep a stack to avoid recursive walk
      stack.push(StackEntry {
        node: select_node,
        edges: nodes[select_node].dependencies.cursor::<true>(),
      });

      // process the top item until stack is empty
      while !stack.is_empty() {
        let top_of_stack_idx = stack.len() - 1;
        let top = &mut stack[top_of_stack_idx];
        // Both dependency representations visit unique edges in descending order.
        if let Some(dependency) = nodes[top.node].dependencies.next::<true>(&mut top.edges) {
          match nodes[dependency].marker {
            Marker::NoMarker => {
              // dependency has not be visited yet
              // mark it as in-progress and recurse
              stack.push(StackEntry {
                node: dependency,
                edges: nodes[dependency].dependencies.cursor::<true>(),
              });
              nodes[dependency].marker = Marker::InProgressMarker;
            }
            Marker::InProgressMarker => {
              // It's a in-progress cycle
              if nodes[dependency].cycle.is_none() {
                let cycle_id = cycle_db.len();
                cycle_db.push(Cycle::with_capacity(stack.len()));
                cycle_db[cycle_id].nodes.insert(dependency);
                nodes[dependency].cycle = Some(cycle_id);
              }
              let cycle = nodes[dependency].cycle.expect("Should exist");

              // set cycle property for each node in the cycle
              // if nodes are already part of a cycle
              // we merge the cycles to a shared cycle
              {
                let mut i = stack.len() - 1;
                while stack[i].node != dependency {
                  let node = stack[i].node;
                  if let Some(node_cycle) = nodes[node].cycle {
                    if node_cycle != cycle {
                      let old_cycle_nodes = std::mem::take(&mut cycle_db[node_cycle].nodes);
                      for cycle_node in old_cycle_nodes {
                        nodes[cycle_node].cycle = Some(cycle);
                        cycle_db[cycle].nodes.insert(cycle_node);
                      }
                    }
                  } else {
                    nodes[node].cycle = Some(cycle);
                    cycle_db[cycle].nodes.insert(node);
                  }

                  if i == 0 {
                    break;
                  } else {
                    i -= 1;
                  }
                }
              }
              // don't recurse into dependencies
              // these are already on the stack
            }
            Marker::DoneAndRootMarker => {
              nodes[dependency].marker = Marker::DoneMarker;
              roots.remove(&dependency);
            }
            Marker::DoneMaybeRootCycleMarker => {
              if let Some(cycle) = nodes[dependency].cycle {
                cycle_db[cycle].is_root = false;
              };
              nodes[dependency].marker = Marker::DoneMarker;
            }
            _ => {}
          }
        } else if let Some(top_of_stack) = stack.pop() {
          nodes[top_of_stack.node].marker = Marker::DoneMarker;
        }
      }
      let cycle = nodes[select_node].cycle;
      if let Some(cycle) = cycle {
        for &node in &cycle_db[cycle].nodes {
          nodes[node].marker = Marker::DoneMaybeRootCycleMarker;
        }
        cycle_db[cycle].is_root = true;
      } else {
        nodes[select_node].marker = Marker::DoneAndRootMarker;
        roots.insert(select_node);
      }
    }
  }

  // Extract roots from root cycles
  // We take the nodes with most incoming edges
  // inside of the cycle

  for cycle in &cycle_db {
    if !cycle.is_root {
      continue;
    }
    let mut max = 0;

    let mut cycle_roots = Vec::new();
    for &node in &cycle.nodes {
      let mut edges = nodes[node].dependencies.cursor::<false>();
      while let Some(dep) = nodes[node].dependencies.next::<false>(&mut edges) {
        if cycle.nodes.contains(&dep) {
          nodes[dep].incoming += 1;
          let incoming = nodes[dep].incoming;
          if incoming < max {
            continue;
          }
          if incoming > max {
            cycle_roots.clear();
            max = incoming;
          }
          cycle_roots.push(dep);
        }
      }
    }
    for cycle_root in cycle_roots {
      roots.insert(cycle_root);
    }
  }

  if roots.is_empty() {
    panic!("Implementation of findGraphRoots is broken")
  }

  let mut roots: Vec<_> = roots.into_iter().map(|root| nodes[root].item).collect();
  if SORTED {
    roots.sort_unstable();
  }
  roots
}

/// The sorted ordinals are a topological order if every edge points forward.
/// In that case the DFS cannot find cycles and its roots have no incoming edge.
fn forward_roots<Item: Hash + Eq + Copy, D: Dependencies>(
  nodes: &[Node<Item, D>],
) -> Option<Vec<Item>> {
  if nodes.len() > usize::BITS as usize {
    return None;
  }
  let mut incoming = 0usize;
  for (ordinal, node) in nodes.iter().enumerate() {
    let targets = node.dependencies.as_mask()?;
    // The lowest set bit is the earliest target; an empty word yields BITS.
    if targets.trailing_zeros() as usize <= ordinal {
      return None;
    }
    incoming |= targets;
  }

  let live = usize::MAX >> (usize::BITS as usize - nodes.len());
  let mut roots = live & !incoming;
  let mut result = Vec::with_capacity(roots.count_ones() as usize);
  while roots != 0 {
    result.push(nodes[roots.trailing_zeros() as usize].item);
    roots &= roots - 1;
  }
  Some(result)
}

#[cfg(test)]
mod tests {
  use rspack_util::sort::SortExt;

  use super::find_graph_roots;

  fn collect_roots(
    items: Vec<u32>,
    dependencies: impl Sync + Fn(u32) -> &'static [u32],
  ) -> Vec<u32> {
    let mut roots = find_graph_roots(items, |item, add_dependency| {
      for dependency in dependencies(item) {
        add_dependency(*dependency);
      }
    });
    roots.sort_insertion();
    roots
  }

  #[test]
  fn finds_roots_for_linear_graph() {
    let roots = collect_roots(vec![1, 2, 3], |item| match item {
      1 => &[2],
      2 => &[3],
      _ => &[],
    });

    assert_eq!(roots, vec![1]);
  }

  #[test]
  fn finds_roots_for_disconnected_graph() {
    let roots = collect_roots(vec![1, 2, 3], |item| match item {
      1 => &[2],
      _ => &[],
    });

    assert_eq!(roots, vec![1, 3]);
  }

  #[test]
  fn extracts_roots_from_root_cycle() {
    let roots = collect_roots(vec![1, 2, 3], |item| match item {
      1 => &[2],
      2 => &[1],
      3 => &[1],
      _ => &[],
    });

    assert_eq!(roots, vec![3]);
  }
}
