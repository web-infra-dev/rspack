//! Index eligible importers by runtime scope and reuse their group roots.
//! A candidate has one module index. Independent copies can have separate
//! vertices, while dependencies with equivalent importers share a representative.

use std::borrow::Cow;

use rspack_collections::{IdentifierMap, IdentifierSet, SsoHashSet};
use rspack_core::{
  ChunkUkey, Compilation, Dependency, DependencyId, ModuleGraphConnection, ModuleIdentifier,
  RuntimeCondition, RuntimeSpec, concatenated_module::is_esm_dep_like, filter_runtime,
};
use rspack_util::sort::SortExt;
use rustc_hash::{FxHashMap, FxHashSet as HashSet};
use smallvec::SmallVec;

use super::{
  ConcatConfiguration, ModuleCandidate, filter_map_batches, for_each_batch, module_runtime,
};

const UNASSIGNED_INDEX: u32 = u32::MAX;
type IndexList = SmallVec<[u32; 2]>;

pub(super) fn build_groups(
  compilation: &Compilation,
  candidates: &mut [ModuleCandidate],
  empty_star_exports: &HashSet<DependencyId>,
) -> (Vec<ConcatConfiguration>, IdentifierMap<u32>) {
  let module_indices = candidates.iter().zip(0..).map(|(n, i)| (n.id, i)).collect();

  let analysis = ImporterAnalysis {
    compilation,
    exports_known: candidates.iter().map(|n| n.exports_known).collect(),
    module_indices,
    empty_star_exports,
  };

  let scope_index = RuntimeScopeIndex::new(&analysis, candidates);

  let mg = compilation.get_module_graph();
  let mut importers = vec![IndexList::new(); scope_index.vertex_count()];
  for_each_batch(&mut importers[..candidates.len()], 16, |offset, rows| {
    let mut seen = IdentifierSet::default();
    for (j, row) in rows.iter_mut().enumerate() {
      let i = offset + j;
      let candidate = candidates[i];
      if !candidate.can_be_inner
        || (candidate.may_span_runtimes
          && (scope_index.scopes_by_module.contains_key(&(i as u32))
            || scope_index.shared.representative.contains_key(&(i as u32))))
      {
        continue;
      }
      *row = analysis.eligible_importers(
        candidate.id,
        &module_runtime(compilation, candidate.id),
        ImporterPlacement::Module(&scope_index),
        &mut mg.get_incoming_connections(&candidate.id),
        &mut seen,
      );
    }
  });

  if !scope_index.scopes_by_module.is_empty() {
    let mut scoped: Vec<_> = scope_index
      .scopes_by_module
      .keys()
      .map(|&i| (i, Vec::new()))
      .collect();
    for_each_batch(&mut scoped, 1, |_, items| {
      let mut seen = IdentifierSet::default();
      for (i, rows) in items {
        *rows = analysis.importers_by_scope(
          &scope_index,
          candidates[*i as usize],
          &scope_index.scopes_by_module[i],
          &mut seen,
        );
      }
    });
    for (_, rows) in scoped {
      for (v, row) in rows {
        importers[v as usize] = row;
      }
    }
  }
  let mut root_by_vertex: Vec<_> = importers
    .iter()
    .enumerate()
    .map(|(i, row)| {
      if row.is_empty() {
        i as u32
      } else {
        UNASSIGNED_INDEX
      }
    })
    .collect();

  let can_be_root = |v| candidates[scope_index.module_index(v) as usize].can_be_root;
  assign_group_roots(&importers, &mut root_by_vertex, &can_be_root);

  let mut members = FxHashMap::<u32, IndexList>::default();
  for (v, &root) in root_by_vertex.iter().enumerate() {
    if v != root as usize {
      members.entry(root).or_default().push(v as u32);
    }
  }
  if !scope_index.scopes_by_module.is_empty() || !empty_star_exports.is_empty() {
    scope_index.reconcile_group_boundaries(
      &analysis,
      candidates,
      &importers,
      &mut root_by_vertex,
      &mut members,
    );
  }

  // A public group may consist entirely of shared dependencies. Only
  // materialize their IDs after the public copies have been reconciled.
  for &parent in scope_index.shared.members.keys() {
    for scope in &scope_index.scopes_by_module[&parent] {
      if root_by_vertex[scope.vertex as usize] == scope.vertex {
        members.entry(scope.vertex).or_default();
      }
    }
  }

  let build_group = |v, resolved: &IndexList| {
    let root = scope_index.module_index(v);
    let root_id = candidates[root as usize].id;
    let mut replacement_chunks = None;
    if let Some(scopes) = scope_index.scopes_by_module.get(&root) {
      // Reconciliation already made all exposed copies identical. Emit once.
      let exposed = || {
        scopes
          .iter()
          .filter(|p| root_by_vertex[p.vertex as usize] == p.vertex)
      };
      if exposed().next()?.vertex != v {
        return None;
      }
      if exposed().count() < scopes.len() {
        let mut chunks = SsoHashSet::default();
        for p in exposed() {
          chunks.extend(p.chunks.iter().copied());
        }
        replacement_chunks = Some(Box::new(chunks));
      }
    }
    let mut ids = SmallVec::<[_; 3]>::with_capacity(resolved.len());
    for m in std::iter::once(root).chain(resolved.iter().map(|&v| scope_index.module_index(v))) {
      if m != root {
        ids.push(candidates[m as usize].id);
      }
      if !scope_index.shared.members.is_empty()
        && let Some(extra) = scope_index.shared.members.get(&m)
      {
        ids.extend(extra.iter().map(|&i| candidates[i as usize].id));
      }
    }
    ids.sort_introsort();
    let runtime = match &replacement_chunks {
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
    group.replacement_chunks = replacement_chunks;
    Some(group)
  };
  let work: Vec<_> = members.into_iter().collect();
  let mut groups = filter_map_batches(&work, 1, |(v, row)| build_group(*v, row));
  groups.sort_introsort_by_key(|g| g.root_module);
  // Keep the dense index for deduplicating importers in the bailout snapshot.
  // A module may occur in several groups in independent runtimes.
  for group in &groups {
    for id in &group.modules {
      candidates[analysis.module_indices[id] as usize].is_grouped = true;
    }
  }
  (groups, analysis.module_indices)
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

/// Facts used to check incoming connections before the graph is rewritten.
struct ImporterAnalysis<'a> {
  compilation: &'a Compilation,
  exports_known: Vec<bool>,
  module_indices: IdentifierMap<u32>,
  empty_star_exports: &'a HashSet<DependencyId>,
}

enum ImporterPlacement<'a> {
  Module(&'a RuntimeScopeIndex),
  RuntimeScope(&'a RuntimeScopeIndex, &'a SsoHashSet<ChunkUkey>),
  // Compare the original placements before creating per-scope vertices.
  IdenticalChunks(&'a SsoHashSet<ChunkUkey>),
}

#[derive(Default)]
struct SharedDependencies {
  // Each shared dependency follows its representative into the final group.
  representative: FxHashMap<u32, u32>,
  members: FxHashMap<u32, IndexList>,
}

impl ImporterAnalysis<'_> {
  // Check each placement once. A shared row must have the same eligible
  // importers in every runtime, including conditionally active references.
  fn common_importers(&self, candidates: &[ModuleCandidate], i: u32) -> Option<IndexList> {
    let candidate = candidates[i as usize];
    if !candidate.can_be_inner {
      return None;
    }
    let artifact = &self.compilation.build_chunk_graph_artifact;
    let mg = self.compilation.get_module_graph();
    let keys = artifact.chunk_graph.get_module_chunks(candidate.id);
    // Chunks with overlapping runtime sets need the full partition first.
    if keys
      .iter()
      .any(|key| artifact.chunk_by_ukey.expect_get(key).runtime().len() != 1)
    {
      return None;
    }
    let parents = self.eligible_importers(
      candidate.id,
      &module_runtime(self.compilation, candidate.id),
      ImporterPlacement::IdenticalChunks(keys),
      &mut mg.get_incoming_connections(&candidate.id),
      &mut IdentifierSet::default(),
    );
    // A parent that cannot host a group might turn its dependency into
    // a new root. Its child cannot unconditionally inherit its owner.
    if parents.is_empty() || parents.iter().any(|&p| !candidates[p as usize].can_be_root) {
      return None;
    }
    Some(parents)
  }

  fn collect_shared_dependencies(
    &self,
    candidates: &[ModuleCandidate],
    scope_candidates: &[u32],
  ) -> SharedDependencies {
    let mut shared = SharedDependencies::default();
    // Empty star re-exports can pin direct children during reconciliation.
    // Keep those boundaries visible to the solver.
    if scope_candidates.len() < 2 || !self.empty_star_exports.is_empty() {
      return shared;
    }
    let mg = self.compilation.get_module_graph();
    let mut common: FxHashMap<_, _> = filter_map_batches(scope_candidates, 1, |&i| {
      let parents = self.common_importers(candidates, i)?;
      let pending = mg
        .get_outgoing_connections(&candidates[i as usize].id)
        .count();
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
      let id = candidates[order[cursor] as usize].id;
      cursor += 1;
      for edge in mg.get_incoming_connections(&id) {
        if let Some(p) = edge
          .original_module_identifier
          .as_ref()
          .and_then(|id| self.module_indices.get(id))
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
      self.share_dependencies_of_fixed_roots(candidates, &common, &mut shared);
    }

    // In forward order an entire diamond can inherit one representative.
    // A join with different representatives still needs per-scope resolution.
    for i in order.into_iter().rev() {
      let parents = &common[&i].0;
      let representative = |p: &u32| shared.representative.get(p).copied().unwrap_or(*p);
      let root = representative(&parents[0]);
      if parents.iter().all(|p| representative(p) == root) {
        shared.representative.insert(i, root);
        shared.members.entry(root).or_default().push(i);
      }
    }
    shared
  }

  fn share_dependencies_of_fixed_roots(
    &self,
    candidates: &[ModuleCandidate],
    common: &FxHashMap<u32, (IndexList, usize)>,
    shared: &mut SharedDependencies,
  ) {
    // Only follow unpeeled rows with one proven importer in every scope.
    // common_importers already checked placement, coverage and root eligibility.
    let mut children = FxHashMap::<u32, IndexList>::default();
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
      let candidate = candidates[root as usize];
      if candidate.can_be_inner
        && mg
          .get_incoming_connections(&candidate.id)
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
        shared.representative.insert(i, root);
        if let Some(next) = children.get(&i) {
          members.extend_from_slice(next);
        }
      }
    }
  }

  // Classify the origins by runtime
  // before consulting dependency kinds: a require in an unrelated runtime
  // cannot prevent a static import here.
  fn importers_by_scope(
    &self,
    scope_index: &RuntimeScopeIndex,
    candidate: ModuleCandidate,
    parts: &[RuntimeScope],
    seen: &mut IdentifierSet,
  ) -> Vec<(u32, IndexList)> {
    let empty = || parts.iter().map(|p| (p.vertex, IndexList::new())).collect();
    if !candidate.can_be_inner {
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
    for edge in mg.get_incoming_connections(&candidate.id) {
      let Some(origin) = edge.original_module_identifier else {
        return empty();
      };
      let scopes = destinations.entry(origin).or_insert_with(|| {
        let mut scope_indices = SmallVec::<[usize; 2]>::new();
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
                scope_indices.push(i);
              }
            }
          }
        }
        scope_indices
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
            candidate.id,
            &p.runtime,
            ImporterPlacement::RuntimeScope(scope_index, &p.chunks),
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
    placement: ImporterPlacement<'_>,
    incoming: &mut dyn Iterator<Item = &ModuleGraphConnection>,
    seen: &mut IdentifierSet,
  ) -> IndexList {
    let compilation = self.compilation;
    let mg = compilation.get_module_graph();
    let cg = &compilation.build_chunk_graph_artifact.chunk_graph;
    if runtime.is_empty() {
      return IndexList::new();
    }
    // A condition true for a shared chunk may still be false for one entry.
    let mut individual_runtimes = None;
    // ESMImportSideEffectDependencyCondition ignores runtime and origin.
    // All these edges evaluate the same existing target. Other conditional
    // dependencies (including guarded specifiers) still need individual checks.
    let mut effects = None;
    let mut importers = IndexList::new();
    let mut pending = SmallVec::<[ModuleIdentifier; 2]>::new();
    seen.clear();
    for edge in incoming {
      if edge.original_module_identifier.is_none()
        && matches!(placement, ImporterPlacement::IdenticalChunks(_))
      {
        return IndexList::new();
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
      if partial
        && (!active.is_true() || matches!(placement, ImporterPlacement::IdenticalChunks(_)))
      {
        return IndexList::new();
      }
      if active.is_false() {
        continue;
      }
      let Some(origin) = edge.original_module_identifier else {
        return IndexList::new();
      };
      if !active.is_true()
        || !is_esm_dep_like(dep)
        || dep.get_phase().is_defer()
        || edge.resolved_original_module_identifier != Some(origin)
      {
        if cg.get_number_of_module_chunks(origin) == 0 {
          continue;
        }
        return IndexList::new();
      }
      // A non-ESM self-reference (for example CSS composition) may still
      // require the module's own factory at runtime.
      if origin == id || seen.contains(&origin) {
        continue;
      }
      let Some(other) = cg.try_get_module_chunks(&origin).filter(|c| !c.is_empty()) else {
        continue;
      };
      let Some(&i) = self.module_indices.get(&origin) else {
        return IndexList::new();
      };
      let parent = match placement {
        ImporterPlacement::IdenticalChunks(keys) => {
          if keys.len() != other.len() || !keys.is_subset(other) {
            return IndexList::new();
          }
          i
        }
        ImporterPlacement::Module(scope_index) => {
          let Some(p) = scope_index.vertex_for_chunks(i, cg.get_module_chunks(id), other) else {
            return IndexList::new();
          };
          p
        }
        ImporterPlacement::RuntimeScope(scope_index, chunks) => {
          let Some(p) = scope_index.vertex_for_chunks(i, chunks, other) else {
            return IndexList::new();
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
      return IndexList::new();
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
struct RuntimeScope {
  vertex: u32,
  chunks: SsoHashSet<ChunkUkey>,
  runtime: RuntimeSpec,
}

// The first vertex of each candidate uses its module index. Extra vertices
// map back to that same index when a module has independent runtime scopes.
struct RuntimeScopeIndex {
  module_count: u32,
  extra_vertex_modules: Vec<u32>,
  scopes_by_module: FxHashMap<u32, Vec<RuntimeScope>>,
  // Dependencies that follow the same importer in every scope.
  shared: SharedDependencies,
  // Any one chunk identifies the origin scope to compare.
  scope_by_chunk: FxHashMap<(u32, ChunkUkey), usize>,
}

impl RuntimeScopeIndex {
  fn new(analysis: &ImporterAnalysis<'_>, candidates: &[ModuleCandidate]) -> Self {
    let artifact = &analysis.compilation.build_chunk_graph_artifact;
    let scope_candidates: Vec<_> = candidates
      .iter()
      .enumerate()
      .filter_map(|(i, n)| n.may_span_runtimes.then_some(i as u32))
      .collect();
    let shared = analysis.collect_shared_dependencies(candidates, &scope_candidates);
    let mut scope_index = Self {
      module_count: candidates.len() as u32,
      extra_vertex_modules: Vec::new(),
      scopes_by_module: FxHashMap::default(),
      shared,
      scope_by_chunk: FxHashMap::default(),
    };
    let parts = scope_candidates.into_iter().filter_map(|i| {
      if scope_index.shared.representative.contains_key(&i) {
        return None;
      }
      let i = i as usize;
      let keys = artifact.chunk_graph.get_module_chunks(candidates[i].id);
      let runtime = |key| artifact.chunk_by_ukey.expect_get(key).runtime();
      let mut scopes = Vec::<RuntimeScope>::new();
      if keys.iter().all(|k| runtime(k).len() == 1) {
        let mut by_runtime = FxHashMap::default();
        for key in keys {
          let r = runtime(key);
          let i = *by_runtime
            .entry(*r.iter().next().expect("single runtime"))
            .or_insert_with(|| {
              let slot = scopes.len();
              scopes.push(RuntimeScope {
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
        scopes.push(RuntimeScope {
          vertex: i as u32,
          chunks,
          runtime: combined,
        });
      }
      (scopes.len() > 1).then_some((i as u32, scopes))
    });
    for (i, mut scopes) in parts {
      for s in scopes.iter_mut().skip(1) {
        s.vertex = scope_index.vertex_count() as u32;
        scope_index.extra_vertex_modules.push(i);
      }
      for (slot, scope) in scopes.iter().enumerate() {
        for &key in &scope.chunks {
          scope_index.scope_by_chunk.insert((i, key), slot);
        }
      }
      scope_index.scopes_by_module.insert(i, scopes);
    }
    scope_index
  }

  fn vertex_count(&self) -> usize {
    self.module_count as usize + self.extra_vertex_modules.len()
  }

  fn module_index(&self, v: u32) -> u32 {
    if v < self.module_count {
      v
    } else {
      self.extra_vertex_modules[(v - self.module_count) as usize]
    }
  }

  fn vertex_for_chunks(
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
    let i = self.shared.representative.get(&i).copied().unwrap_or(i);
    let &slot = self.scope_by_chunk.get(&(i, *chunks.iter().next()?))?;
    let scope = &self.scopes_by_module[&i][slot];
    same(&scope.chunks).then_some(scope.vertex)
  }

  // All public copies of a root share one replacement in ModuleGraph.
  // A different set of private members in each copy cannot be represented.
  // Pin just the first module beyond their common boundary. Dropping the
  // whole group would also split private cycles below that module.
  fn reconcile_group_boundaries(
    &self,
    analysis: &ImporterAnalysis,
    candidates: &[ModuleCandidate],
    rows: &[IndexList],
    root_by_vertex: &mut [u32],
    members: &mut FxHashMap<u32, IndexList>,
  ) {
    let mg = analysis.compilation.get_module_graph();
    loop {
      let mut boundaries = Vec::new();

      // A star re-export of an empty CommonJS module needs its wrapper
      // unless the target joins the same group. Enforce this before choosing
      // replacements: discarding a group afterwards can strand an inner
      // module whose public factory was replaced in a different runtime.
      for dep in analysis.empty_star_exports {
        let Some(&origin) = mg
          .get_parent_module(dep)
          .and_then(|id| analysis.module_indices.get(id))
        else {
          continue;
        };
        let target = mg
          .module_identifier_by_dependency_id(dep)
          .and_then(|id| analysis.module_indices.get(id));
        let mut check = |v: u32| {
          let owner = root_by_vertex[v as usize];
          let Some(group) = members.get(&owner) else {
            return;
          };
          if target.is_some_and(|&id| {
            self.module_index(owner) == id || group.iter().any(|&m| self.module_index(m) == id)
          }) {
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
        if let Some(scopes) = self.scopes_by_module.get(&origin) {
          for scope in scopes {
            check(scope.vertex);
          }
        } else {
          check(origin);
        }
      }
      for (&root, scopes) in &self.scopes_by_module {
        let public = || {
          scopes
            .iter()
            .filter(|s| root_by_vertex[s.vertex as usize] == s.vertex)
        };
        let copies = public().count();
        if copies < 2 {
          continue;
        }
        let mut counts = FxHashMap::<u32, usize>::default();
        for s in public() {
          if let Some(group) = members.get(&s.vertex) {
            for &v in group {
              *counts.entry(self.module_index(v)).or_default() += 1;
            }
          }
        }
        let common = |v| {
          let id = self.module_index(v);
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
        if let Some(group) = members.remove(&root_by_vertex[v as usize]) {
          affected.extend(group);
        }
      }
      for &v in &affected {
        root_by_vertex[v as usize] = UNASSIGNED_INDEX;
      }
      for v in boundaries {
        root_by_vertex[v as usize] = v;
      }
      assign_group_roots(rows, root_by_vertex, &|v| {
        candidates[self.module_index(v) as usize].can_be_root
      });
      for v in affected {
        let root = root_by_vertex[v as usize];
        if v != root {
          members.entry(root).or_default().push(v);
        }
      }
    }
  }
}

// Follow edges towards importers. Tarjan finishes these components before
// the modules they import, so we can assign owners as soon as an SCC closes.
fn assign_group_roots(
  importers: &[IndexList],
  root_by_vertex: &mut [u32],
  can_be_root: &dyn Fn(u32) -> bool,
) {
  let mut discovery = vec![0u32; importers.len()];
  let mut low = vec![0u32; importers.len()];
  let mut active = Vec::<u32>::new();
  // Explicit DFS frames (module, next edge) keep deep chains off the call stack.
  let mut frames = Vec::<(u32, u32)>::new();
  // If all importers have final owners there can be no unclosed cycle here.
  #[inline]
  fn try_assign_root(
    m: u32,
    rows: &[IndexList],
    roots: &mut [u32],
    can_be_root: &dyn Fn(u32) -> bool,
  ) -> bool {
    let i = m as usize;
    if roots[i] != UNASSIGNED_INDEX {
      return true;
    }
    let row = &rows[i];
    let mut owner = m;
    if let Some((&p, tail)) = row.split_first() {
      owner = roots[p as usize];
      if owner == UNASSIGNED_INDEX {
        return false;
      }
      for &q in tail {
        let o = roots[q as usize];
        if o == UNASSIGNED_INDEX {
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
    if try_assign_root(start as u32, importers, root_by_vertex, can_be_root) {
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
          if !try_assign_root(p, importers, root_by_vertex, can_be_root) {
            frames.push((p, 0));
          }
        } else if root_by_vertex[importer] == UNASSIGNED_INDEX {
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
        .map(|&p| root_by_vertex[p as usize])
        .filter(|&o| o != UNASSIGNED_INDEX);
      let mut owner = external
        .next()
        .filter(|&root| can_be_root(root) && external.all(|o| o == root));
      if owner.is_none() && members.len() > 1 {
        // Find every public member before assigning any owners. An internal
        // edge must not look like another entry just because we visited it first.
        let entries: IndexList = members
          .iter()
          .copied()
          .filter(|&m| {
            importers[m as usize]
              .iter()
              .any(|&p| root_by_vertex[p as usize] != UNASSIGNED_INDEX)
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
            root_by_vertex[entry as usize] = entry;
          }
          // The component is closed. Reuse its low-link slots as local indices.
          assign_private_cycle_roots(members, importers, root_by_vertex, can_be_root, &mut low);
          active.truncate(first);
          continue;
        }
      }
      for &m in members {
        root_by_vertex[m as usize] = owner.unwrap_or(m);
      }
      active.truncate(first);
    }
  }
}

// A private member belongs to an entry if every path from outside the SCC
// passes through that entry. Find the immediate dominators of the import
// graph with a virtual root above the public members (Lengauer–Tarjan).
// Only multi-entry components with private members need this extra work.
fn assign_private_cycle_roots(
  members: &[u32],
  importers: &[IndexList],
  root_by_vertex: &mut [u32],
  can_be_root: &dyn Fn(u32) -> bool,
  index: &mut [u32],
) {
  // Build forward edges only for private members. All their importers
  // are inside this component. Public members keep their own factories.
  let mut imports = vec![IndexList::new(); members.len()];
  for (i, &m) in members.iter().enumerate() {
    index[m as usize] = i as u32;
  }
  let mut stack = Vec::new();
  for &m in members {
    if root_by_vertex[m as usize] != UNASSIGNED_INDEX {
      stack.push((m, 1));
    } else {
      for &p in &importers[m as usize] {
        imports[index[p as usize] as usize].push(m);
      }
    }
  }

  // Number vertices in DFS preorder. 0 means unlinked, 1 is the virtual root.
  let mut order = vec![UNASSIGNED_INDEX; 2];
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

  let mut buckets = vec![IndexList::new(); n];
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
      let candidate = root_by_vertex[order[idom[i]] as usize];
      if can_be_root(candidate) {
        owner = candidate;
      }
    }
    root_by_vertex[m as usize] = owner;
  }
}
