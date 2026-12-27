use rspack_collections::IdentifierMap;
use rustc_hash::FxHashMap as HashMap;

use crate::{AsyncDependenciesBlockIdMap, ChunkGroupUkey, ChunkUkey, ModuleIdentifier};

pub mod chunk_graph_chunk;
pub mod chunk_graph_module;
mod narrow_chunk_loading;
pub use chunk_graph_chunk::{ChunkGraphChunk, ChunkIdMap, ChunkSizeOptions, IndexChunkIdMap};
pub use chunk_graph_module::{ChunkGraphModule, ModuleId, ModuleIdMap};

#[derive(Debug, Clone, Default)]
pub struct ChunkGraph {
  /// If a module is imported dynamically, it will be assigned to a unique ChunkGroup
  pub(crate) block_to_chunk_group_ukey: AsyncDependenciesBlockIdMap<ChunkGroupUkey>,
  /// Order-preserving subsets of a shared group's loading chunks, keyed by import site.
  pub(crate) block_loading_chunks: AsyncDependenciesBlockIdMap<Vec<ChunkUkey>>,

  pub(crate) chunk_graph_module_by_module_identifier: IdentifierMap<ChunkGraphModule>,
  chunk_graph_chunk_by_chunk_ukey: HashMap<ChunkUkey, ChunkGraphChunk>,

  runtime_ids: HashMap<String, Option<String>>,
}

impl ChunkGraph {
  pub fn is_entry_module(&self, module_id: &ModuleIdentifier) -> bool {
    let cgm = self.expect_chunk_graph_module(*module_id);
    cgm
      .extras
      .as_ref()
      .is_some_and(|extras| !extras.entry_in_chunks.is_empty())
  }

  /// Tarjan's algorithm, iterative so deep chunk graphs cannot overflow the stack.
  /// Returns the components in reverse topological order: leaves first.
  pub fn strongly_connected_components(
    nodes: &[ChunkUkey],
    edges: &HashMap<ChunkUkey, Vec<ChunkUkey>>,
  ) -> Vec<Vec<ChunkUkey>> {
    struct NodeState {
      index: usize,
      low_link: usize,
      on_stack: bool,
    }

    let mut states: HashMap<ChunkUkey, NodeState> = HashMap::default();
    let mut stack = vec![];
    let mut components = vec![];
    let mut next_index = 0;

    for root in nodes {
      if states.contains_key(root) {
        continue;
      }
      // Each frame is a node and the position of the next edge to visit.
      let mut frames = vec![(*root, 0usize)];
      while let Some((node, edge_index)) = frames.last_mut() {
        let node = *node;
        if *edge_index == 0 && !states.contains_key(&node) {
          states.insert(
            node,
            NodeState {
              index: next_index,
              low_link: next_index,
              on_stack: true,
            },
          );
          next_index += 1;
          stack.push(node);
        }

        if let Some(&child) = edges
          .get(&node)
          .and_then(|children| children.get(*edge_index))
        {
          *edge_index += 1;
          match states.get(&child) {
            None => frames.push((child, 0)),
            Some(child_state) if child_state.on_stack => {
              let child_index = child_state.index;
              let state = states
                .get_mut(&node)
                .expect("visited node should have state");
              state.low_link = state.low_link.min(child_index);
            }
            Some(_) => {}
          }
          continue;
        }

        frames.pop();
        let (index, low_link) = {
          let state = &states[&node];
          (state.index, state.low_link)
        };
        if let Some((parent, _)) = frames.last() {
          let parent_state = states.get_mut(parent).expect("parent should have state");
          parent_state.low_link = parent_state.low_link.min(low_link);
        }
        if low_link == index {
          let mut component = vec![];
          loop {
            let member = stack.pop().expect("component root should be on the stack");
            states
              .get_mut(&member)
              .expect("stacked node should have state")
              .on_stack = false;
            component.push(member);
            if member == node {
              break;
            }
          }
          components.push(component);
        }
      }
    }

    components
  }
}
