//! Build the importer graph, group modules and handle existing entry-local copies.

use indexmap::IndexSet;
use itertools::Itertools;
use rayon::prelude::*;
use rspack_collections::{IdentifierMap, IdentifierSet};
use rspack_core::{
  ChunkUkey, Compilation, CompilationLogger, Dependency, DependencyId, Logger,
  ModuleGraphConnection, ModuleIdentifier, RuntimeCondition, RuntimeSpec,
  concatenated_module::is_esm_dep_like, filter_runtime, module_analyzed_side_effect_free,
};
use rustc_hash::{FxBuildHasher, FxHashMap, FxHashSet as HashSet};
use smallvec::SmallVec;

use super::{ConcatConfiguration, Node, module_runtime};

const UNASSIGNED: u32 = u32::MAX;
type Edges = SmallVec<[u32; 2]>;
type GroupsByRoot = FxHashMap<u32, ConcatConfiguration>;

pub(super) fn plan_groups(
  compilation: &Compilation,
  nodes: &mut [Node],
  empty_star_exports: &HashSet<DependencyId>,
  logger: &CompilationLogger,
) -> Vec<ConcatConfiguration> {
  let start = logger.time("index concatenation candidates");
  // Reserve u32::MAX for modules that have not yet been assigned.
  let count = u32::try_from(nodes.len()).expect("too many modules for concatenation");
  let indices = nodes.iter().zip(0..count).map(|(n, i)| (n.id, i)).collect();

  let graph = ImportGraph {
    compilation,
    exports_known: nodes.iter().map(|n| n.exports_known).collect(),
    indices,
    empty_star_exports,
  };
  logger.time_end(start);

  let owners = graph.group_roots(nodes, logger);

  let start = logger.time("build concatenation groups");
  // SCC ownership is independent of traversal order. Only the member order
  // inside a group contributes to its identifier. Sort each group separately,
  // keeping its root first and the entry-local suffix in its own order.
  let mut members = FxHashMap::<u32, SmallVec<[ModuleIdentifier; 3]>>::default();
  for (i, &root) in owners.iter().enumerate() {
    if root as usize != i && nodes[root as usize].can_be_root {
      members.entry(root).or_default().push(nodes[i].id);
    }
  }
  let mut groups: GroupsByRoot = members
    .into_par_iter()
    .map(|(root, mut ids)| {
      ids.sort_unstable();
      let mut group = new_group(compilation, nodes[root as usize].id, ids.len() + 1);
      group.modules.extend(ids);
      (root, group)
    })
    .collect();
  logger.time_end(start);

  let start = logger.time("merge entry copies");
  graph.merge_entry_copies(nodes, &owners, &mut groups);
  logger.time_end(start);

  let start = logger.time("finalize concatenation groups");
  // Sort identifiers instead of moving whole configurations during the sort.
  let mut roots: Vec<_> = groups.values().map(|g| g.root_module).collect();
  roots.sort_unstable();
  let mut groups: Vec<_> = roots
    .into_iter()
    .map(|id| groups.remove(&graph.indices[&id]).expect("group root"))
    .collect();
  if !empty_star_exports.is_empty() {
    groups.retain(|group| graph.includes_empty_star_targets(group));
  }
  // Reuse the existing dense index for diagnostics.
  // A module may occur in several groups in independent runtimes.
  for group in &groups {
    for id in &group.modules {
      nodes[graph.indices[id] as usize].grouped = true;
    }
  }
  logger.time_end(start);
  groups
}

fn new_group(
  compilation: &Compilation,
  id: ModuleIdentifier,
  capacity: usize,
) -> ConcatConfiguration {
  let runtime = module_runtime(compilation, id);
  let exports = compilation.exports_info_artifact.get_exports_info_data(&id);
  let active_runtime = match filter_runtime(Some(&runtime), |r| exports.is_module_used(r)) {
    RuntimeCondition::Boolean(true) => Some(runtime.into_owned()),
    RuntimeCondition::Boolean(false) => None,
    RuntimeCondition::Spec(spec) => Some(spec),
  };
  ConcatConfiguration::with_capacity(id, active_runtime, capacity)
}

struct ImportGraph<'a> {
  compilation: &'a Compilation,
  exports_known: Vec<bool>,
  indices: IdentifierMap<u32>,
  empty_star_exports: &'a HashSet<DependencyId>,
}

struct EntryCopy<'a> {
  chunk: ChunkUkey,
  group: Option<&'a ConcatConfiguration>,
}

impl ImportGraph<'_> {
  fn group_roots(&self, nodes: &[Node], logger: &CompilationLogger) -> Vec<u32> {
    let start = logger.time("collect module importers");
    let compilation = self.compilation;
    let mg = compilation.get_module_graph();
    let mut owners = vec![UNASSIGNED; nodes.len()];
    let importers: Vec<_> = nodes
      .par_iter()
      .with_min_len(16)
      .map_init(IdentifierSet::default, |seen, node| {
        if !node.can_be_inner {
          return Edges::new();
        }
        let id = node.id;
        let runtime = module_runtime(compilation, id);
        self.eligible_importers(id, &runtime, None, mg.get_incoming_connections(&id), seen)
      })
      .zip(owners.par_iter_mut())
      .enumerate()
      .map(|(i, (row, owner))| {
        // An empty row cannot join another group. Publish its owner now
        // so direct imports can resolve it without entering DFS.
        if row.is_empty() {
          *owner = i as u32;
        }
        row
      })
      .collect();
    logger.time_end(start);

    let start = logger.time("assign group roots");
    assign_group_roots(
      &importers,
      &mut owners,
      &|m| nodes[m as usize].can_be_root,
      None,
    );
    logger.time_end(start);
    owners
  }

  // A blocked module may still absorb its dependencies, but cannot become
  // an inner module itself. Never cross a factory boundary within a runtime.
  fn eligible_importers<'a>(
    &self,
    id: ModuleIdentifier,
    runtime: &RuntimeSpec,
    local_copy: Option<&EntryCopy<'_>>,
    incoming: impl Iterator<Item = &'a ModuleGraphConnection>,
    seen: &mut IdentifierSet,
  ) -> Edges {
    let compilation = self.compilation;
    let mg = compilation.get_module_graph();
    let cg = &compilation.build_chunk_graph_artifact.chunk_graph;
    if runtime.is_empty() {
      return Edges::new();
    }
    // Equal chunk sets below imply equal runtime sets. For shared chunks,
    // a condition true for the union may still be false for one entry.
    let mut individual_runtimes = None;
    // ESMImportSideEffectDependencyCondition ignores runtime and origin.
    // All these edges evaluate the same existing target. Other conditional
    // dependencies (including guarded specifiers) still need individual checks.
    let mut effects = None;
    let mut importers = Edges::new();
    let mut pending = SmallVec::<[ModuleIdentifier; 2]>::new();
    seen.clear();
    for edge in incoming {
      let state = |spec: &RuntimeSpec| {
        edge.active_state(
          mg,
          Some(spec),
          &compilation.module_graph_cache_artifact,
          &compilation
            .build_module_graph_artifact
            .side_effects_state_artifact,
          &compilation.exports_info_artifact,
        )
      };
      let dep = mg.dependency_by_id(&edge.dependency_id);
      let invariant = edge.conditional
        && dep
          .downcast_ref::<crate::dependency::ESMImportSideEffectDependency>()
          .is_some();
      let active = if invariant {
        *effects.get_or_insert_with(|| state(runtime))
      } else {
        state(runtime)
      };
      let partial = if edge.conditional && !invariant && runtime.len() > 1 {
        let specs = individual_runtimes.get_or_insert_with(|| {
          runtime
            .iter()
            .map(|&r| RuntimeSpec::from_iter([r]))
            .collect::<Vec<_>>()
        });
        specs.iter().any(|spec| state(spec) != active)
      } else {
        false
      };
      if partial && !active.is_true() {
        return Edges::new();
      }
      if active.is_false() {
        continue;
      }
      let Some(origin) = edge.original_module_identifier else {
        return Edges::new();
      };
      if !active.is_true()
        || !is_esm_dep_like(dep)
        || dep.get_phase().is_defer()
        || edge.resolved_original_module_identifier != Some(origin)
      {
        if cg.get_number_of_module_chunks(origin) == 0 {
          continue;
        }
        return Edges::new();
      }
      // A non-ESM self-reference (for example CSS composition) may still
      // require the module's own factory at runtime.
      if origin == id || seen.contains(&origin) {
        continue;
      }
      let Some(other) = cg
        .try_get_module_chunks(&origin)
        .filter(|chunks| !chunks.is_empty())
      else {
        continue;
      };
      let Some(&i) = self.indices.get(&origin) else {
        return Edges::new();
      };
      let colocated = match local_copy {
        Some(copy) => {
          // A validated ESM back edge inside the group moves with its root.
          if copy
            .group
            .is_some_and(|group| group.modules.contains(&origin))
          {
            continue;
          }
          other.contains(&copy.chunk)
        }
        None => {
          let chunks = cg.get_module_chunks(id);
          other.len() == chunks.len() && other.is_subset(chunks)
        }
      };
      if !colocated {
        return Edges::new();
      }

      // Code generation coalesces imports by origin and target. Require
      // one independently usable edge covering every runtime per origin.
      // An additional guarded use does not narrow that edge's coverage.
      if partial || !self.can_reference_exports(i, dep) {
        pending.push(origin);
        continue;
      }
      seen.insert(origin);
      importers.push(i);
    }
    if pending.iter().any(|id| !seen.contains(id)) {
      return Edges::new();
    }
    importers
  }

  // An unknown export surface can still forward statically named bindings.
  fn can_reference_exports(&self, index: u32, dep: &dyn Dependency) -> bool {
    let compilation = self.compilation;
    let mg = compilation.get_module_graph();
    self.exports_known[index as usize]
      || self.empty_star_exports.contains(dep.id())
      || dep
        .as_module_dependency()
        .expect("module dependency")
        .get_referenced_exports(
          mg,
          &compilation.module_graph_cache_artifact,
          &compilation.exports_info_artifact,
          None,
        )
        .iter()
        .all(|item| !item.name.is_empty())
  }

  // Empty star targets may omit the wrapper only if they actually join the group.
  fn includes_empty_star_targets(&self, group: &ConcatConfiguration) -> bool {
    let mg = self.compilation.get_module_graph();
    group.modules.iter().all(|id| {
      mg.module_by_identifier(id)
        .expect("module")
        .build_info()
        .all_star_exports
        .iter()
        .all(|dep| {
          !self.empty_star_exports.contains(dep)
            || mg
              .module_identifier_by_dependency_id(dep)
              .is_some_and(|target| group.modules.contains(target))
        })
    })
  }

  // Entry chunks can already contain separate copies of a module. Partition
  // incoming edges by runtime so a require in one entry does not block ESM
  // concatenation in another. Only move copies that already exist.
  fn merge_entry_copies(&self, nodes: &[Node], owners: &[u32], groups: &mut GroupsByRoot) {
    let compilation = self.compilation;
    let mg = compilation.get_module_graph();
    let artifact = &compilation.build_chunk_graph_artifact;
    let cg = &artifact.chunk_graph;
    let mut seen = IdentifierSet::default();
    let mut graph = EntryCopyGraph::default();
    // Share the incoming list between all chunks with the same runtime.
    let mut by_runtime = FxHashMap::<_, (Option<u32>, SmallVec<[_; 2]>)>::default();
    'nodes: for (i, node) in nodes.iter().enumerate() {
      let id = node.id;
      if !node.multiple_chunks || !node.can_be_inner || owners[i] as usize != i {
        continue;
      }
      let chunks = cg.get_module_chunks(id);
      by_runtime.clear();
      for &key in chunks {
        for &r in artifact.chunk_by_ukey.expect_get(&key).runtime().iter() {
          by_runtime.entry(r).or_default();
        }
      }
      // A single runtime cannot move a subset of the copies. Equal chunk
      // sets were already handled by the global pass.
      if by_runtime.len() < 2 {
        continue;
      }
      for edge in mg.get_incoming_connections(&id) {
        let Some(origin) = edge.original_module_identifier else {
          continue 'nodes;
        };
        if cg.get_number_of_module_chunks(origin) == 0 {
          continue;
        }
        for r in module_runtime(compilation, origin).iter() {
          if let Some((_, edges)) = by_runtime.get_mut(r) {
            edges.push(edge);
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
        let edges = runtime.iter().flat_map(|r| by_runtime[r].1.iter().copied());
        let mut importers = self.eligible_importers(id, runtime, Some(&copy), edges, &mut seen);
        // Collapse the already planned groups before solving each chunk.
        for parent in &mut importers {
          *parent = graph.intern_vertex(key, owners[*parent as usize]);
        }
        let vertex = graph.intern_vertex(key, i as u32);
        graph.importers[vertex as usize] = importers;
        copies.push(vertex);
        // A runtime has one module cache. All its copies must move to
        // the same destination, even if other runtimes can move independently.
        for r in runtime.iter() {
          let (previous, _) = by_runtime.get_mut(r).expect("chunk runtime");
          if let Some(other) = previous.replace(vertex) {
            graph.shared.push((other, vertex));
          }
        }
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

const BLOCKED: u32 = u32::MAX;

// Chunk-local graphs are disjoint, so a single SCC traversal can process
// them together. Single-chunk importers are terminal vertices.
#[derive(Default)]
struct EntryCopyGraph {
  vertices: IndexSet<(ChunkUkey, u32), FxBuildHasher>,
  importers: Vec<Edges>,
  // Global root and its local vertices, in identifier order.
  copies: Vec<(u32, Edges)>,
  shared: Vec<(u32, u32)>,
}

impl EntryCopyGraph {
  fn intern_vertex(&mut self, chunk: ChunkUkey, root: u32) -> u32 {
    let (index, inserted) = self.vertices.insert_full((chunk, root));
    if inserted {
      self.importers.push(Edges::new());
    }
    u32::try_from(index).expect("too many module copies")
  }

  fn apply(mut self, compilation: &Compilation, nodes: &[Node], groups: &mut GroupsByRoot) {
    if self.copies.is_empty() {
      return;
    }
    // Compute a destination separately in each chunk, then validate moves
    // that have to agree across chunks before changing any group.
    let mut targets = vec![UNASSIGNED; self.importers.len()];
    let mut in_cycle = vec![false; self.importers.len()];
    assign_group_roots(
      &self.importers,
      &mut targets,
      // A module with conflicting importers must keep its own factory.
      // It can still host dependencies in all of its chunks.
      &|v| nodes[self.vertices[v as usize].1 as usize].can_be_root,
      Some(&mut in_cycle),
    );
    for (v, target) in targets.iter_mut().enumerate() {
      *target = if *target as usize != v {
        self.vertices[*target as usize].1
      } else {
        BLOCKED
      };
    }
    self.validate_moves(compilation, nodes, groups, &mut targets, &in_cycle);

    for (root, copies) in self.copies {
      // validate_moves puts copies with the same destination together.
      let mut destinations = copies
        .into_iter()
        .map(|i| targets[i as usize])
        .filter(|&target| target != BLOCKED)
        .dedup()
        .peekable();
      if destinations.peek().is_none() {
        continue;
      }
      let source = groups.remove(&root);
      for destination in destinations {
        let target = groups
          .entry(destination)
          .or_insert_with(|| new_group(compilation, nodes[destination as usize].id, 2));
        if let Some(group) = &source {
          target.modules.extend(group.modules.iter().copied());
        } else {
          target.add(nodes[root as usize].id);
        }
      }
    }
  }

  fn validate_moves(
    &mut self,
    compilation: &Compilation,
    nodes: &[Node],
    groups: &GroupsByRoot,
    targets: &mut [u32],
    in_cycle: &[bool],
  ) {
    let cg = &compilation.build_chunk_graph_artifact.chunk_graph;
    let mut pending = Vec::new();
    let mut linked = Vec::new();
    let destination = |&v: &u32| targets[v as usize];
    // Equal destinations already move together via the coverage check below.
    for &(a, b) in &self.shared {
      if destination(&a) != destination(&b) {
        pending.extend([a, b]);
      }
    }
    for (root, copies) in &mut self.copies {
      // Each source has exactly one copy per chunk. A shared destination
      // can absorb it only if all of that destination's chunks agree.
      if copies
        .iter()
        .map(destination)
        .any(|t| t != BLOCKED && nodes[t as usize].multiple_chunks)
      {
        copies.sort_unstable_by_key(destination);
        for vertices in copies.chunk_by(|a, b| destination(a) == destination(b)) {
          let target = destination(&vertices[0]);
          if target == BLOCKED {
            continue;
          }
          if vertices.len() != cg.get_number_of_module_chunks(nodes[target as usize].id) {
            pending.extend_from_slice(vertices);
          } else {
            // A later rejection must cancel every copy of the same move.
            linked.extend(vertices.windows(2).map(|p| (p[0], p[1])));
          }
        }
      }

      let Some(group) = groups.get(root) else {
        continue;
      };
      let movable = |v: &u32| targets[*v as usize] != BLOCKED;
      // Only an entry-local cycle needs to split an existing group. An
      // initially valid destination can still be rejected below, so also
      // check groups whose copies appear to be movable in every chunk.
      if copies.iter().any(|&v| movable(&v) && in_cycle[v as usize])
        && can_split_group(compilation, group)
      {
        continue;
      }
      if copies.iter().all(movable) {
        linked.extend(copies.windows(2).map(|p| (p[0], p[1])));
      } else {
        pending.extend(copies.iter().copied().filter(movable));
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
    for (a, b) in linked {
      dependents[a as usize].push(b);
      dependents[b as usize].push(a);
    }
    while let Some(v) = pending.pop() {
      if targets[v as usize] != BLOCKED {
        targets[v as usize] = BLOCKED;
        pending.extend_from_slice(&dependents[v as usize]);
      }
    }
  }
}

// Splitting a group leaves separate factories in the blocked chunks. Keep
// cycles with observable initialization intact. A cycle of pure declarations
// (e.g. two mutually recursive functions) does not need this protection.
fn can_split_group(compilation: &Compilation, group: &ConcatConfiguration) -> bool {
  let mg = compilation.get_module_graph();
  let members = &group.modules;
  let effects = &compilation
    .build_module_graph_artifact
    .side_effects_state_artifact;
  if members.iter().all(|id| {
    let module = mg.module_by_identifier(id).expect("group member");
    module_analyzed_side_effect_free(module.as_ref(), effects) == Some(true)
  }) {
    return true;
  }

  // Peel off modules in importer order to check for an internal cycle.
  let mut remaining = vec![0usize; members.len()];
  let mut imports = vec![Edges::new(); members.len()];
  for (i, id) in members.iter().enumerate() {
    for edge in mg.get_outgoing_connections(id) {
      if let Some(j) = members.get_index_of(edge.module_identifier()) {
        imports[i].push(j as u32);
        remaining[j] += 1;
      }
    }
  }
  let mut ready: Vec<_> = (0..members.len()).filter(|&i| remaining[i] == 0).collect();
  let mut left = members.len();
  while let Some(i) = ready.pop() {
    left -= 1;
    for &child in &imports[i] {
      let j = child as usize;
      remaining[j] -= 1;
      if remaining[j] == 0 {
        ready.push(j);
      }
    }
  }
  left == 0
}

// Follow edges towards importers. Tarjan finishes these components before
// the modules they import, so we can assign owners as soon as an SCC closes.
// Share the same traversal code between the global and entry-local graphs.
// Only the check for a potential root differs.
fn assign_group_roots(
  importers: &[Edges],
  owners: &mut [u32],
  can_be_root: &dyn Fn(u32) -> bool,
  mut in_cycle: Option<&mut [bool]>,
) {
  let mut discovery = vec![0u32; importers.len()];
  let mut low = vec![0u32; importers.len()];
  let mut active = Vec::<u32>::new();
  // Explicit DFS frames (module, next edge) keep deep chains off the call stack.
  let mut frames = Vec::<(u32, u32)>::new();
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
    if finish(start as u32, importers, owners, can_be_root) {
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
          if !finish(p, importers, owners, can_be_root) {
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
      if members.len() > 1
        && let Some(flags) = in_cycle.as_deref_mut()
      {
        for &m in members {
          flags[m as usize] = true;
        }
      }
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
        } else if !entries.is_empty() && entries.len() < members.len() {
          // Pin all public factories at once. Their private dependencies
          // can still have a common owner even with multiple incoming edges.
          for &entry in &entries {
            owners[entry as usize] = entry;
          }
          // The component is closed. Reuse its low-link slots as local indices.
          assign_private_roots(members, importers, owners, can_be_root, &mut low);
          active.truncate(first);
          continue;
        }
      }
      for &m in members {
        owners[m as usize] = owner.unwrap_or(m);
      }
      active.truncate(first);
    }
  }
}

// A private member belongs to an entry if every path from outside the SCC
// passes through that entry. Find the immediate dominators of the import
// graph with a virtual root above the public members (Lengauer–Tarjan).
// Only multi-entry components with private members need this extra work.
fn assign_private_roots(
  members: &[u32],
  importers: &[Edges],
  owners: &mut [u32],
  can_be_root: &dyn Fn(u32) -> bool,
  index: &mut [u32],
) {
  // Build forward edges only for private members. All their importers
  // are inside this component. Public members keep their own factories.
  let mut imports = vec![Edges::new(); members.len()];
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

  let mut buckets = vec![Edges::new(); n];
  let mut idom = vec![0; n];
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
      idom[v] = if semi[u] < semi[v] { u } else { p };
    }
  }
  // Resolve provisional dominators in preorder and inherit the outermost
  // eligible factory. Children of the virtual root remain independent.
  for i in 2..n {
    if idom[i] != semi[i] {
      idom[i] = idom[idom[i]];
    }
    debug_assert!((1..i).contains(&idom[i]));
    let m = order[i];
    let mut owner = m;
    if idom[i] != 1 {
      let candidate = owners[order[idom[i]] as usize];
      if can_be_root(candidate) {
        owner = candidate;
      }
    }
    owners[m as usize] = owner;
  }
}
