//! Plan independent copies without changing the global owner of a module.
use indexmap::IndexSet;
use rspack_collections::IdentifierSet;
use rspack_core::{ChunkUkey, Compilation};
use rustc_hash::{FxBuildHasher, FxHashMap};
use smallvec::SmallVec;

use super::{Edges, EntryCopy, GroupsByRoot, ImportGraph, Node, assign_group_roots, new_group};

impl ImportGraph<'_> {
  // Entry chunks can already contain separate copies of a module. Partition
  // incoming edges by runtime so a require in one entry does not block ESM
  // concatenation in another. Never create a new copy or split a shared root.
  pub(super) fn merge_entry_copies(
    &self,
    nodes: &[Node],
    owners: &[u32],
    groups: &mut GroupsByRoot,
  ) {
    let compilation = self.compilation;
    let mg = compilation.get_module_graph();
    let artifact = &compilation.build_chunk_graph_artifact;
    let cg = &artifact.chunk_graph;
    let mut seen = IdentifierSet::default();
    let mut graph = EntryCopyGraph::default();
    let mut chunk_by_runtime = FxHashMap::default();
    let mut incoming_by_chunk: FxHashMap<_, SmallVec<[_; 2]>> = FxHashMap::default();
    for (i, node) in nodes.iter().enumerate() {
      let id = node.id;
      if !node.can_be_inner || owners[i] as usize != i || cg.get_number_of_module_chunks(id) < 2 {
        continue;
      }
      let chunks = cg.get_module_chunks(id);
      chunk_by_runtime.clear();
      if !chunks.iter().all(|key| {
        let runtime = artifact.chunk_by_ukey.expect_get(key).runtime();
        !runtime.is_empty()
          && runtime
            .iter()
            .all(|&r| chunk_by_runtime.insert(r, *key).is_none())
      }) {
        continue;
      }
      incoming_by_chunk.clear();
      for edge in mg.get_incoming_connections(&id) {
        let Some(origin) = edge.original_module_identifier else {
          incoming_by_chunk.clear();
          break;
        };
        if cg.get_number_of_module_chunks(origin) == 0 {
          continue;
        }
        for r in cg
          .get_module_runtimes_iter(origin, &artifact.chunk_by_ukey)
          .flat_map(|rt| rt.iter())
        {
          if let Some(&key) = chunk_by_runtime.get(r) {
            incoming_by_chunk.entry(key).or_default().push(edge);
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
        let edges = incoming_by_chunk.remove(&key).into_iter().flatten();
        let mut importers = self.eligible_importers(id, runtime, Some(&copy), edges, &mut seen);
        // Collapse the already planned groups. A shared importer can itself
        // move into a different single-chunk root in each runtime.
        for parent in &mut importers {
          *parent = graph.intern_vertex(key, owners[*parent as usize]);
        }
        let vertex = graph.intern_vertex(key, i as u32);
        graph.importers[vertex as usize] = importers;
        copies.push(vertex);
      }
      graph.copies.push((i as u32, copies));
    }
    // Append local copies in identifier order, independent of graph traversal.
    graph
      .copies
      .sort_unstable_by_key(|(root, _)| nodes[*root as usize].id);
    graph.apply(self.compilation, nodes, groups);
  }
}

// Chunk-local graphs are disjoint, so a single SCC traversal can process
// them together. Single-chunk importers are terminal vertices.
#[derive(Default)]
struct EntryCopyGraph {
  vertices: IndexSet<(ChunkUkey, u32), FxBuildHasher>,
  importers: Vec<Edges>,
  // Global root and its local vertices, in identifier order.
  copies: Vec<(u32, Edges)>,
}

impl EntryCopyGraph {
  fn intern_vertex(&mut self, chunk: ChunkUkey, root: u32) -> u32 {
    let (index, inserted) = self.vertices.insert_full((chunk, root));
    if inserted {
      self.importers.push(Edges::new());
    }
    u32::try_from(index).expect("too many module copies")
  }

  fn apply(self, compilation: &Compilation, nodes: &[Node], groups: &mut GroupsByRoot) {
    if self.copies.is_empty() {
      return;
    }
    let cg = &compilation.build_chunk_graph_artifact.chunk_graph;
    // Only move copies into existing single-chunk roots. A cycle of local
    // vertices cannot create a new factory for just one copy of a shared root.
    let mut targets = assign_group_roots(&self.importers, &|v| {
      // A single-chunk destination is always a terminal in the copy graph.
      self.importers[v as usize].is_empty()
    });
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
  fn retain_shared_groups(&self, groups: &GroupsByRoot, targets: &mut [u32]) {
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
    let mut dependents = vec![Edges::new(); self.importers.len()];
    for (v, importers) in self.importers.iter().enumerate() {
      for &parent in importers {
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
