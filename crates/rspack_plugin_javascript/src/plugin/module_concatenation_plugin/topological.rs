//! Project eligible imports onto independent runtime scopes before assigning owners.

use std::borrow::Cow;

use rspack_collections::{IdentifierMap, IdentifierSet, SsoHashSet};
use rspack_core::{
  ChunkUkey, Compilation, CompilationLogger, Dependency, DependencyId, Logger,
  ModuleGraphConnection, ModuleIdentifier, RuntimeCondition, RuntimeSpec,
  concatenated_module::is_esm_dep_like, filter_runtime,
};
use rspack_util::sort::SortExt;
use rustc_hash::{FxHashMap, FxHashSet as HashSet};
use smallvec::SmallVec;

use super::{ConcatConfiguration, Node, filter_map_batches, for_each_batch, module_runtime};

const UNASSIGNED: u32 = u32::MAX;
type Edges = SmallVec<[u32; 2]>;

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

  let start = logger.time("partition module runtimes");
  let layout = Layout::new(&graph, nodes);
  logger.time_end(start);

  let start = logger.time("collect module importers");
  let mg = compilation.get_module_graph();
  let mut importers = vec![Edges::new(); layout.len()];
  for_each_batch(&mut importers[..nodes.len()], 16, |offset, rows| {
    let mut seen = IdentifierSet::default();
    for (j, row) in rows.iter_mut().enumerate() {
      let i = offset + j;
      let node = nodes[i];
      if !node.can_be_inner
        || (node.may_need_scopes
          && (layout.split.contains_key(&(i as u32))
            || layout.shared.parent.contains_key(&(i as u32))))
      {
        continue;
      }
      *row = graph.eligible_importers(
        node.id,
        &module_runtime(compilation, node.id),
        Placement::Module(&layout),
        &mut mg.get_incoming_connections(&node.id),
        &mut seen,
      );
    }
  });

  if !layout.split.is_empty() {
    let mut scoped: Vec<_> = layout.split.keys().map(|&i| (i, Vec::new())).collect();
    for_each_batch(&mut scoped, 1, |_, items| {
      let mut seen = IdentifierSet::default();
      for (i, rows) in items {
        *rows = graph.scoped_importers(&layout, nodes[*i as usize], &layout.split[i], &mut seen);
      }
    });
    for (_, rows) in scoped {
      for (v, row) in rows {
        importers[v as usize] = row;
      }
    }
  }
  let mut owners: Vec<_> = importers
    .iter()
    .enumerate()
    .map(|(i, row)| if row.is_empty() { i as u32 } else { UNASSIGNED })
    .collect();
  logger.time_end(start);

  let start = logger.time("assign group roots");
  let can_be_root = |v| nodes[layout.node(v) as usize].can_be_root;
  assign_group_roots(&importers, &mut owners, &can_be_root);
  logger.time_end(start);

  let start = logger.time("build concatenation groups");
  let mut members = FxHashMap::<u32, Edges>::default();
  for (v, &root) in owners.iter().enumerate() {
    if v != root as usize {
      members.entry(root).or_default().push(v as u32);
    }
  }
  if !layout.split.is_empty() || !empty_star_exports.is_empty() {
    layout.reconcile(&graph, nodes, &importers, &mut owners, &mut members);
  }

  // A public group may consist entirely of shared dependencies. Only
  // materialize their IDs after the public copies have been reconciled.
  for &parent in layout.shared.members.keys() {
    for scope in &layout.split[&parent] {
      if owners[scope.vertex as usize] == scope.vertex {
        members.entry(scope.vertex).or_default();
      }
    }
  }

  let build = |v, resolved: &Edges| {
    let root = layout.node(v);
    let root_id = nodes[root as usize].id;
    let mut placement = None;
    if let Some(scopes) = layout.split.get(&root) {
      // Reconciliation already made all exposed copies identical. Emit once.
      let exposed = || {
        scopes
          .iter()
          .filter(|p| owners[p.vertex as usize] == p.vertex)
      };
      if exposed().next()?.vertex != v {
        return None;
      }
      if exposed().count() < scopes.len() {
        let mut chunks = SsoHashSet::default();
        for p in exposed() {
          chunks.extend(p.chunks.iter().copied());
        }
        placement = Some(Box::new(chunks));
      }
    }
    let mut ids = SmallVec::<[_; 3]>::with_capacity(resolved.len());
    for m in std::iter::once(root).chain(resolved.iter().map(|&v| layout.node(v))) {
      if m != root {
        ids.push(nodes[m as usize].id);
      }
      if !layout.shared.members.is_empty()
        && let Some(extra) = layout.shared.members.get(&m)
      {
        ids.extend(extra.iter().map(|&i| nodes[i as usize].id));
      }
    }
    ids.sort_introsort();
    let runtime = match &placement {
      None => module_runtime(compilation, root_id),
      Some(p) => Cow::Owned(RuntimeSpec::from_runtimes(p.iter().map(|key| {
        compilation
          .build_chunk_graph_artifact
          .chunk_by_ukey
          .expect_get(key)
          .runtime()
      }))),
    };
    let mut group = new_group(compilation, root_id, ids.len() + 1, runtime);
    group.modules.extend(ids);
    group.placement = placement;
    Some(group)
  };
  let work: Vec<_> = members.into_iter().collect();
  let mut groups = filter_map_batches(&work, 1, |(v, row)| build(*v, row));
  logger.time_end(start);
  let start = logger.time("finalize concatenation groups");
  groups.sort_introsort_by_key(|g| g.root_module);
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
  runtime: Cow<'_, RuntimeSpec>,
) -> ConcatConfiguration {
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

enum Placement<'a> {
  Module(&'a Layout),
  Scope(&'a Layout, &'a SsoHashSet<ChunkUkey>),
  // Compare the original placements before creating per-scope vertices.
  Common(&'a SsoHashSet<ChunkUkey>),
}

#[derive(Default)]
struct Shared {
  // Map a dependency to its representative and keep the inverse list for emission.
  parent: FxHashMap<u32, u32>,
  members: FxHashMap<u32, Edges>,
}

impl ImportGraph<'_> {
  // Check each placement once. A shared row must have the same eligible
  // importers in every runtime, including conditionally active references.
  fn common_importers(&self, nodes: &[Node], i: u32) -> Option<Edges> {
    let node = nodes[i as usize];
    if !node.can_be_inner {
      return None;
    }
    let artifact = &self.compilation.build_chunk_graph_artifact;
    let mg = self.compilation.get_module_graph();
    let keys = artifact.chunk_graph.get_module_chunks(node.id);
    // Chunks with overlapping runtime sets need the full partition first.
    if keys
      .iter()
      .any(|key| artifact.chunk_by_ukey.expect_get(key).runtime().len() != 1)
    {
      return None;
    }
    let parents = self.eligible_importers(
      node.id,
      &module_runtime(self.compilation, node.id),
      Placement::Common(keys),
      &mut mg.get_incoming_connections(&node.id),
      &mut IdentifierSet::default(),
    );
    // A parent that cannot host a group might turn its dependency into
    // a new root. Its child cannot unconditionally inherit its owner.
    if parents.is_empty() || parents.iter().any(|&p| !nodes[p as usize].can_be_root) {
      return None;
    }
    Some(parents)
  }

  fn shared_dependencies(&self, nodes: &[Node], candidates: &[u32]) -> Shared {
    let mut shared = Shared::default();
    // Empty star re-exports can pin direct children during reconciliation.
    // Keep those boundaries visible to the solver.
    if candidates.len() < 2 || !self.empty_star_exports.is_empty() {
      return shared;
    }
    let mg = self.compilation.get_module_graph();
    let mut common: FxHashMap<_, _> = filter_map_batches(candidates, 1, |&i| {
      let parents = self.common_importers(nodes, i)?;
      let pending = mg.get_outgoing_connections(&nodes[i as usize].id).count();
      Some((i, (parents, pending)))
    })
    .into_iter()
    .collect();

    // Peel the common DAG from its leaves. Keep cycles and paths back to
    // runtime-specific rows explicit for the existing SCC solver.
    let mut order: Vec<_> = common
      .iter()
      .filter_map(|(&i, &(_, n))| (n == 0).then_some(i))
      .collect();
    let mut cursor = 0;
    while cursor < order.len() {
      let id = nodes[order[cursor] as usize].id;
      cursor += 1;
      for edge in mg.get_incoming_connections(&id) {
        if let Some(p) = edge
          .original_module_identifier
          .as_ref()
          .and_then(|id| self.indices.get(id))
          && let Some((_, n)) = common.get_mut(p)
        {
          *n -= 1;
          if *n == 0 {
            order.push(*p);
          }
        }
      }
    }

    // Peeling stops at a runtime-specific dependency. A prefix above it
    // can still be shared when its root must stay public in every scope.
    if order.len() < common.len() {
      self.share_prefixes(nodes, &common, &mut shared);
    }

    // In forward order an entire diamond can inherit one representative.
    // A join with different representatives still needs per-scope resolution.
    for i in order.into_iter().rev() {
      let parents = &common[&i].0;
      let representative = |p: &u32| shared.parent.get(p).copied().unwrap_or(*p);
      let root = representative(&parents[0]);
      if parents.iter().all(|p| representative(p) == root) {
        shared.parent.insert(i, root);
        shared.members.entry(root).or_default().push(i);
      }
    }
    shared
  }

  fn share_prefixes(
    &self,
    nodes: &[Node],
    common: &FxHashMap<u32, (Edges, usize)>,
    shared: &mut Shared,
  ) {
    // Only follow unpeeled rows with one proven importer in every scope.
    // common_importers already checked placement, coverage and root eligibility.
    let mut children = FxHashMap::<u32, Edges>::default();
    for (&i, (parents, pending)) in common {
      if *pending != 0
        && let [p] = parents.as_slice()
      {
        children.entry(*p).or_default().push(i);
      }
    }

    let mg = self.compilation.get_module_graph();
    for (&root, first) in &children {
      if common.contains_key(&root) {
        continue;
      }
      // A failed common check alone doesn't pin a root. With no ESM
      // imports, eligible_importers cannot produce a parent in any scope.
      let node = nodes[root as usize];
      if node.can_be_inner
        && mg
          .get_incoming_connections(&node.id)
          .any(|edge| is_esm_dep_like(mg.dependency_by_id(&edge.dependency_id)))
      {
        continue;
      }
      // Each child has one parent, so no cycle is reachable from a root.
      // Use the member list as the queue and keep joins explicit.
      let members = shared.members.entry(root).or_default();
      members.extend_from_slice(first);
      let mut cursor = 0;
      while cursor < members.len() {
        let i = members[cursor];
        cursor += 1;
        shared.parent.insert(i, root);
        if let Some(next) = children.get(&i) {
          members.extend_from_slice(next);
        }
      }
    }
  }

  // Classify the origins by runtime
  // before consulting dependency kinds: a require in an unrelated runtime
  // cannot prevent a static import here.
  fn scoped_importers(
    &self,
    layout: &Layout,
    node: Node,
    parts: &[Scope],
    seen: &mut IdentifierSet,
  ) -> Vec<(u32, Edges)> {
    let empty = || parts.iter().map(|p| (p.vertex, Edges::new())).collect();
    if !node.can_be_inner {
      return empty();
    }
    let compilation = self.compilation;
    let mg = compilation.get_module_graph();
    let cg = &compilation.build_chunk_graph_artifact.chunk_graph;
    let mut index = FxHashMap::default();
    let mut rows = vec![SmallVec::<[&ModuleGraphConnection; 2]>::new(); parts.len()];
    for (i, part) in parts.iter().enumerate() {
      for &r in part.runtime.iter() {
        index.insert(r, i);
      }
    }
    // An origin can have several edges and hundreds of chunks in the
    // same runtime. Compute its distinct destinations once for this target.
    let mut destinations = IdentifierMap::default();
    let mut last_origin = vec![None; parts.len()];
    for edge in mg.get_incoming_connections(&node.id) {
      let Some(origin) = edge.original_module_identifier else {
        return empty();
      };
      let scopes = destinations.entry(origin).or_insert_with(|| {
        let mut indices = SmallVec::<[usize; 2]>::new();
        if cg.get_number_of_module_chunks(origin) != 0 {
          for spec in cg.get_module_runtimes_iter(
            origin,
            &compilation.build_chunk_graph_artifact.chunk_by_ukey,
          ) {
            for r in spec.iter() {
              if let Some(&i) = index.get(r)
                && last_origin[i] != Some(origin)
              {
                last_origin[i] = Some(origin);
                indices.push(i);
              }
            }
          }
        }
        indices
      });
      for &i in scopes.iter() {
        rows[i].push(edge);
      }
    }
    parts
      .iter()
      .zip(rows)
      .map(|(p, row)| {
        (
          p.vertex,
          self.eligible_importers(
            node.id,
            &p.runtime,
            Placement::Scope(layout, &p.chunks),
            &mut row.into_iter(),
            seen,
          ),
        )
      })
      .collect()
  }

  // A blocked module may still absorb its dependencies, but cannot become
  // an inner module itself. Never cross a factory boundary within a runtime.
  fn eligible_importers(
    &self,
    id: ModuleIdentifier,
    runtime: &RuntimeSpec,
    placement: Placement<'_>,
    incoming: &mut dyn Iterator<Item = &ModuleGraphConnection>,
    seen: &mut IdentifierSet,
  ) -> Edges {
    let compilation = self.compilation;
    let mg = compilation.get_module_graph();
    let cg = &compilation.build_chunk_graph_artifact.chunk_graph;
    if runtime.is_empty() {
      return Edges::new();
    }
    // A condition true for a shared chunk may still be false for one entry.
    let mut individual_runtimes = None;
    // ESMImportSideEffectDependencyCondition ignores runtime and origin.
    // All these edges evaluate the same existing target. Other conditional
    // dependencies (including guarded specifiers) still need individual checks.
    let mut effects = None;
    let mut importers = Edges::new();
    let mut pending = SmallVec::<[ModuleIdentifier; 2]>::new();
    seen.clear();
    for edge in incoming {
      if edge.original_module_identifier.is_none() && matches!(placement, Placement::Common(_)) {
        return Edges::new();
      }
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
      // The shared pass must prove equivalence before dropping a row.
      // The scoped pass may accept a guarded use alongside an unconditional one.
      if partial && (!active.is_true() || matches!(placement, Placement::Common(_))) {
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
      let Some(other) = cg.try_get_module_chunks(&origin).filter(|c| !c.is_empty()) else {
        continue;
      };
      let Some(&i) = self.indices.get(&origin) else {
        return Edges::new();
      };
      let parent = match placement {
        Placement::Common(keys) => {
          if keys.len() != other.len() || !keys.is_subset(other) {
            return Edges::new();
          }
          i
        }
        Placement::Module(layout) => {
          let Some(p) = layout.vertex(i, cg.get_module_chunks(id), other) else {
            return Edges::new();
          };
          p
        }
        Placement::Scope(layout, chunks) => {
          let Some(p) = layout.vertex(i, chunks, other) else {
            return Edges::new();
          };
          p
        }
      };

      // Code generation coalesces imports by origin and target. Require
      // one independently usable edge covering every runtime per origin.
      // An additional guarded use does not narrow that edge's coverage.
      if partial || !self.can_reference_exports(i, dep) {
        pending.push(origin);
        continue;
      }
      seen.insert(origin);
      importers.push(parent);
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
}

// Each module keeps its pre-order slot. Additional slots are only needed
// when two copies can be initialized independently. Scopes sharing even a
// single runtime must agree, including transitive overlap through a third copy.
struct Scope {
  vertex: u32,
  chunks: SsoHashSet<ChunkUkey>,
  runtime: RuntimeSpec,
}

struct Layout {
  base: u32,
  extra: Vec<u32>,
  split: FxHashMap<u32, Vec<Scope>>,
  // Dependencies that follow the same importer in every scope.
  shared: Shared,
  // Any one chunk identifies the origin scope to compare.
  by_chunk: FxHashMap<(u32, ChunkUkey), usize>,
}

impl Layout {
  fn new(graph: &ImportGraph<'_>, nodes: &[Node]) -> Self {
    let artifact = &graph.compilation.build_chunk_graph_artifact;
    let candidates: Vec<_> = nodes
      .iter()
      .enumerate()
      .filter_map(|(i, n)| n.may_need_scopes.then_some(i as u32))
      .collect();
    let shared = graph.shared_dependencies(nodes, &candidates);
    let mut layout = Self {
      base: nodes.len() as u32,
      extra: Vec::new(),
      split: FxHashMap::default(),
      shared,
      by_chunk: FxHashMap::default(),
    };
    let parts = candidates.into_iter().filter_map(|i| {
      if layout.shared.parent.contains_key(&i) {
        return None;
      }
      let i = i as usize;
      let keys = artifact.chunk_graph.get_module_chunks(nodes[i].id);
      let runtime = |key| artifact.chunk_by_ukey.expect_get(key).runtime();
      let mut scopes = Vec::<Scope>::new();
      if keys.iter().all(|k| runtime(k).len() == 1) {
        let mut by_runtime = FxHashMap::default();
        for key in keys {
          let r = runtime(key);
          let i = *by_runtime
            .entry(*r.iter().next().expect("single runtime"))
            .or_insert_with(|| {
              let slot = scopes.len();
              scopes.push(Scope {
                vertex: i as u32,
                chunks: SsoHashSet::default(),
                runtime: r.clone(),
              });
              slot
            });
          scopes[i].chunks.insert(*key);
        }
        return Some((i as u32, scopes));
      }
      for key in keys {
        let r = runtime(key);
        if r.is_empty() {
          return None;
        }
        if let Some(s) = scopes.iter_mut().find(|s| r.is_subset(&s.runtime)) {
          s.chunks.insert(*key);
          continue;
        }
        let mut chunks = SsoHashSet::default();
        chunks.insert(*key);
        let mut combined = r.clone();
        scopes.retain(|s| {
          if r.is_disjoint(&s.runtime) {
            return true;
          }
          combined.extend(&s.runtime);
          chunks.extend(s.chunks.iter().copied());
          false
        });
        scopes.push(Scope {
          vertex: i as u32,
          chunks,
          runtime: combined,
        });
      }
      (scopes.len() > 1).then_some((i as u32, scopes))
    });
    for (i, mut scopes) in parts {
      for s in scopes.iter_mut().skip(1) {
        s.vertex = u32::try_from(layout.base as usize + layout.extra.len())
          .expect("too many concatenation scopes");
        layout.extra.push(i);
      }
      for (slot, scope) in scopes.iter().enumerate() {
        for &key in &scope.chunks {
          layout.by_chunk.insert((i, key), slot);
        }
      }
      layout.split.insert(i, scopes);
    }
    layout
  }

  fn len(&self) -> usize {
    self.base as usize + self.extra.len()
  }

  fn node(&self, v: u32) -> u32 {
    if v < self.base {
      v
    } else {
      self.extra[(v - self.base) as usize]
    }
  }

  fn vertex(
    &self,
    i: u32,
    chunks: &SsoHashSet<ChunkUkey>,
    original: &SsoHashSet<ChunkUkey>,
  ) -> Option<u32> {
    let same =
      |other: &SsoHashSet<ChunkUkey>| other.len() == chunks.len() && other.is_subset(chunks);
    if same(original) {
      return Some(i);
    }
    if original.len() <= chunks.len() {
      return None;
    }
    // An explicit join may import through a shared branch of a diamond.
    let i = self.shared.parent.get(&i).copied().unwrap_or(i);
    let &slot = self.by_chunk.get(&(i, *chunks.iter().next()?))?;
    let scope = &self.split[&i][slot];
    same(&scope.chunks).then_some(scope.vertex)
  }

  // All public copies of a root share one replacement in ModuleGraph.
  // A different set of private members in each copy cannot be represented.
  // Pin just the first module beyond their common boundary. Dropping the
  // whole group would also split private cycles below that module.
  fn reconcile(
    &self,
    graph: &ImportGraph,
    nodes: &[Node],
    rows: &[Edges],
    owners: &mut [u32],
    members: &mut FxHashMap<u32, Edges>,
  ) {
    let mg = graph.compilation.get_module_graph();
    loop {
      let mut boundaries = Vec::new();

      // A star re-export of an empty CommonJS module needs its wrapper
      // unless the target joins the same group. Enforce this before choosing
      // replacements: discarding a group afterwards can strand an inner
      // module whose public factory was replaced in a different runtime.
      for dep in graph.empty_star_exports {
        let Some(&origin) = mg
          .get_parent_module(dep)
          .and_then(|id| graph.indices.get(id))
        else {
          continue;
        };
        let target = mg
          .module_identifier_by_dependency_id(dep)
          .and_then(|id| graph.indices.get(id));
        let mut check = |v: u32| {
          let owner = owners[v as usize];
          let Some(group) = members.get(&owner) else {
            return;
          };
          if target
            .is_some_and(|&id| self.node(owner) == id || group.iter().any(|&m| self.node(m) == id))
          {
            return;
          }
          if owner == v {
            boundaries.extend(
              group
                .iter()
                .copied()
                .filter(|&m| rows[m as usize].contains(&v)),
            );
          } else {
            boundaries.push(v);
          }
        };
        if let Some(scopes) = self.split.get(&origin) {
          for scope in scopes {
            check(scope.vertex);
          }
        } else {
          check(origin);
        }
      }
      for (&root, scopes) in &self.split {
        let public = || {
          scopes
            .iter()
            .filter(|s| owners[s.vertex as usize] == s.vertex)
        };
        let copies = public().count();
        if copies < 2 {
          continue;
        }
        let mut counts = FxHashMap::<u32, usize>::default();
        for s in public() {
          if let Some(group) = members.get(&s.vertex) {
            for &v in group {
              *counts.entry(self.node(v)).or_default() += 1;
            }
          }
        }
        let common = |v| {
          let id = self.node(v);
          id == root || counts.get(&id) == Some(&copies)
        };
        for s in public() {
          if let Some(group) = members.get(&s.vertex) {
            for &v in group {
              if !common(v) && rows[v as usize].iter().any(|&p| common(p)) {
                boundaries.push(v);
              }
            }
          }
        }
      }
      if boundaries.is_empty() {
        return;
      }

      // Each pass permanently pins at least one new root. Only the groups
      // that contained a new boundary need to redistribute their members.
      let mut affected = Vec::new();
      for &v in &boundaries {
        if let Some(group) = members.remove(&owners[v as usize]) {
          affected.extend(group);
        }
      }
      for &v in &affected {
        owners[v as usize] = UNASSIGNED;
      }
      for v in boundaries {
        owners[v as usize] = v;
      }
      assign_group_roots(rows, owners, &|v| nodes[self.node(v) as usize].can_be_root);
      for v in affected {
        let root = owners[v as usize];
        if v != root {
          members.entry(root).or_default().push(v);
        }
      }
    }
  }
}

// Follow edges towards importers. Tarjan finishes these components before
// the modules they import, so we can assign owners as soon as an SCC closes.
fn assign_group_roots(importers: &[Edges], owners: &mut [u32], can_be_root: &dyn Fn(u32) -> bool) {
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
