//! Plan independent copies without changing the global owner of a module.
use indexmap::IndexSet;
use rspack_collections::IdentifierSet;
use rspack_core::{ChunkUkey, Compilation};
use rustc_hash::{FxBuildHasher, FxHashMap};

use super::{Edges, EntryCopy, Groups, ImportGraph, Node, assign_groups, new_group};

impl ImportGraph<'_> {
  // Entry chunks can already contain separate copies of a module. Partition
  // incoming edges by runtime so a require in one entry does not block ESM
  // concatenation in another. Never create a new copy or split a shared root.
  pub(super) fn add_entry_copies(&self, nodes: &[Node], owners: &[u32], groups: &mut Groups) {
    let compilation = self.compilation;
    let mg = compilation.get_module_graph();
    let artifact = &compilation.build_chunk_graph_artifact;
    let cg = &artifact.chunk_graph;
    let mut seen = IdentifierSet::default();
    let mut graph = CopyGraph::default();
    for (i, node) in nodes.iter().enumerate() {
      let id = node.id;
      if !node.can_be_inner || owners[i] as usize != i || cg.get_number_of_module_chunks(id) < 2 {
        continue;
      }
      let chunks = cg.get_module_chunks(id);
      let mut by_runtime = FxHashMap::default();
      if !chunks.iter().all(|key| {
        let runtime = artifact.chunk_by_ukey.expect_get(key).runtime();
        !runtime.is_empty()
          && runtime
            .iter()
            .all(|&r| by_runtime.insert(r, *key).is_none())
      }) {
        continue;
      }
      let mut local: FxHashMap<_, Vec<_>> = FxHashMap::default();
      for edge in mg.get_incoming_connections(&id) {
        let Some(origin) = edge.original_module_identifier else {
          local.clear();
          break;
        };
        if cg.get_number_of_module_chunks(origin) == 0 {
          continue;
        }
        for r in cg
          .get_module_runtimes_iter(origin, &artifact.chunk_by_ukey)
          .flat_map(|rt| rt.iter())
        {
          if let Some(&key) = by_runtime.get(r) {
            local.entry(key).or_default().push(edge);
          }
        }
      }
      let source = groups.get(&(i as u32));
      let mut copies = Edges::new();
      for &key in chunks {
        let copy = EntryCopy {
          chunk: key,
          group: source,
        };
        let runtime = artifact.chunk_by_ukey.expect_get(&key).runtime();
        let edges = local.remove(&key).into_iter().flatten();
        let mut parents = self.importers(id, runtime, Some(&copy), edges, &mut seen);
        // Collapse the already planned groups. A shared importer can itself
        // move into a different single-chunk root in each runtime.
        for parent in &mut parents {
          *parent = graph.vertex(key, owners[*parent as usize]);
        }
        let vertex = graph.vertex(key, i as u32);
        graph.parents[vertex as usize] = parents;
        copies.push(vertex);
      }
      graph.copies.push((i as u32, copies));
    }
    graph.apply(self.compilation, nodes, groups);
  }
}

// Chunk-local graphs are disjoint, so a single SCC traversal can process
// them together. Single-chunk importers are terminal vertices.
#[derive(Default)]
struct CopyGraph {
  vertices: IndexSet<(ChunkUkey, u32), FxBuildHasher>,
  parents: Vec<Edges>,
  // Global root and its local vertices, in the original module order.
  copies: Vec<(u32, Edges)>,
}

impl CopyGraph {
  fn vertex(&mut self, chunk: ChunkUkey, root: u32) -> u32 {
    let (index, inserted) = self.vertices.insert_full((chunk, root));
    if inserted {
      self.parents.push(Edges::new());
    }
    u32::try_from(index).expect("too many module copies")
  }

  fn apply(self, compilation: &Compilation, nodes: &[Node], groups: &mut Groups) {
    if self.copies.is_empty() {
      return;
    }
    let cg = &compilation.build_chunk_graph_artifact.chunk_graph;
    let mut targets = assign_groups(&self.parents);
    // A copy can only disappear into a root unique to its own chunk.
    // A root shared across chunks would change all its other copies too.
    for target in &mut targets {
      let root = self.vertices[*target as usize].1;
      let node = &nodes[root as usize];
      *target = if node.can_be_root && cg.get_number_of_module_chunks(node.id) == 1 {
        root
      } else {
        BLOCKED
      };
    }
    self.retain_shared_groups(groups, &mut targets);

    for (root, copies) in self.copies {
      let mut destinations = copies
        .into_iter()
        .map(|i| targets[i as usize])
        .filter(|&target| target != BLOCKED)
        .peekable();
      if destinations.peek().is_none() {
        continue;
      }
      let source = groups.remove(&root);
      for destination in destinations {
        let target = groups
          .entry(destination)
          .or_insert_with(|| new_group(compilation, nodes[destination as usize].id));
        if let Some(group) = &source {
          target.modules.extend(group.modules.iter().copied());
        } else {
          target.add(nodes[root as usize].id);
        }
      }
    }
  }

  // A planned group replaces its root in every chunk. If one copy must
  // keep the factory, retain all siblings and the dependencies that were
  // going to move through them. Only build reverse edges on this slow path.
  fn retain_shared_groups(&self, groups: &Groups, targets: &mut [u32]) {
    let mut pending = Vec::new();
    for (root, copies) in &self.copies {
      if groups.contains_key(root) && copies.iter().any(|&v| targets[v as usize] == BLOCKED) {
        pending.extend(
          copies
            .iter()
            .copied()
            .filter(|&v| targets[v as usize] != BLOCKED),
        );
      }
    }
    if pending.is_empty() {
      return;
    }
    let mut dependents = vec![Edges::new(); self.parents.len()];
    for (v, parents) in self.parents.iter().enumerate() {
      for &parent in parents {
        dependents[parent as usize].push(v as u32);
      }
    }
    for (root, copies) in &self.copies {
      if groups.contains_key(root) {
        for pair in copies.windows(2) {
          dependents[pair[0] as usize].push(pair[1]);
          dependents[pair[1] as usize].push(pair[0]);
        }
      }
    }
    while let Some(v) = pending.pop() {
      if targets[v as usize] != BLOCKED {
        targets[v as usize] = BLOCKED;
        pending.extend_from_slice(&dependents[v as usize]);
      }
    }
  }
}

const BLOCKED: u32 = u32::MAX;
