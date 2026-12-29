//! Build the two importer graphs. An empty row forces a factory boundary.
//! Every active reference must allow concatenation, including repeated uses
//! from the same origin. A single unconditional use can cover a guarded use.

use rayon::prelude::*;
use rspack_collections::{IdentifierMap, IdentifierSet};
use rspack_core::{
  Compilation, ConnectionState, Dependency, ModuleGraphConnection, ModuleIdentifier, RuntimeSpec,
  concatenated_module::is_esm_dep_like,
};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use super::{
  super::module_runtime, Candidates, ChunkSet, RuntimeScopes, VertexList, ownership::assign_owners,
  same_chunks, scopes::Partition,
};

pub(super) struct ImporterAnalysis<'a> {
  pub compilation: &'a Compilation,
  pub candidates: &'a Candidates,
}

#[derive(Default)]
pub(super) struct SharedGroups {
  pub root_of: FxHashMap<u32, u32>,
  pub members: FxHashMap<u32, VertexList>,
}

enum Placement<'a> {
  // No per-runtime decisions have been made yet.
  Shared(&'a ChunkSet),
  Scoped(&'a RuntimeScopes<'a>, &'a ChunkSet),
}

impl ImporterAnalysis<'_> {
  /// Collapse edges that are valid in every copy. A runtime-specific edge
  /// ends a group, but its target can still absorb its own dependencies.
  pub fn shared_groups(&self) -> SharedGroups {
    let partition_candidates = &self.candidates.partition_candidates;
    let mut shared = SharedGroups::default();
    // Empty CommonJS star reexports may require splitting an internal edge.
    if partition_candidates.len() < 2 || !self.candidates.empty_star_exports.is_empty() {
      return shared;
    }
    // Identical placements guarantee all eligible importers are in this graph.
    let local_index: FxHashMap<_, _> = partition_candidates.iter().copied().zip(0u32..).collect();
    let rows: Vec<_> = partition_candidates
      .par_iter()
      .map_init(IdentifierSet::default, |seen, &module| {
        let candidate = self.candidates.modules[module as usize];
        if !candidate.can_be_inner {
          return VertexList::new();
        }
        let artifact = &self.compilation.build_chunk_graph_artifact;
        let chunks = artifact.chunk_graph.get_module_chunks(candidate.identifier);
        if chunks
          .iter()
          .any(|key| artifact.chunk_by_ukey.expect_get(key).runtime().len() != 1)
        {
          return VertexList::new();
        }
        let mut parents =
          self.module_importers(candidate.identifier, Placement::Shared(chunks), seen);
        // A parent that cannot host a group may force a new boundary.
        if parents
          .iter()
          .any(|&parent| !self.candidates.modules[parent as usize].can_be_root)
        {
          return VertexList::new();
        }
        for parent in &mut parents {
          *parent = local_index[parent];
        }
        parents
      })
      .collect();
    let owners = assign_owners(&rows, &|vertex| {
      self.candidates.modules[partition_candidates[vertex as usize] as usize].can_be_root
    });
    for (&module, owner) in partition_candidates.iter().zip(owners) {
      let root = partition_candidates[owner as usize];
      if module != root {
        shared.root_of.insert(module, root);
        shared.members.entry(root).or_default().push(module);
      }
    }
    shared
  }

  /// Single-placement modules use their original slot. For split modules
  /// we scan incoming connections once and dispatch them to independent rows.
  pub fn scoped_importers(&self, scopes: &RuntimeScopes) -> Vec<VertexList> {
    let candidates = &self.candidates.modules;
    let mut rows = vec![VertexList::new(); scopes.vertex_count()];
    rows[..candidates.len()]
      .par_iter_mut()
      .enumerate()
      .for_each_init(IdentifierSet::default, |seen, (index, row)| {
        let candidate = candidates[index];
        let module = index as u32;
        if !candidate.can_be_inner
          || scopes.partition(module).is_some()
          || scopes.shared.root_of.contains_key(&module)
        {
          return;
        }
        let chunks = self
          .compilation
          .build_chunk_graph_artifact
          .chunk_graph
          .get_module_chunks(candidate.identifier);
        *row = self.module_importers(
          candidate.identifier,
          Placement::Scoped(scopes, chunks),
          seen,
        );
      });

    let split: Vec<_> = scopes
      .partitions
      .par_iter()
      .map_init(IdentifierSet::default, |seen, partition| {
        let candidate = candidates[partition.module() as usize];
        if !candidate.can_be_inner {
          return Vec::new();
        }
        self.partition_importers(candidate.identifier, partition, scopes, seen)
      })
      .collect();
    for (partition, result) in scopes.partitions.iter().zip(split) {
      for (scope, importers) in partition.scopes.iter().zip(result) {
        rows[scope.vertex as usize] = importers;
      }
    }
    rows
  }

  fn module_importers(
    &self,
    id: ModuleIdentifier,
    placement: Placement,
    seen: &mut IdentifierSet,
  ) -> VertexList {
    self.eligible_importers(
      id,
      &module_runtime(self.compilation, id),
      placement,
      &mut self
        .compilation
        .get_module_graph()
        .get_incoming_connections(&id),
      seen,
    )
  }

  // A require in an unrelated runtime cannot block an ESM import here.
  fn partition_importers(
    &self,
    id: ModuleIdentifier,
    partition: &Partition,
    scopes: &RuntimeScopes,
    seen: &mut IdentifierSet,
  ) -> Vec<VertexList> {
    let compilation = self.compilation;
    let artifact = &compilation.build_chunk_graph_artifact;
    let cg = &artifact.chunk_graph;
    let mut rows = vec![SmallVec::<[&ModuleGraphConnection; 2]>::new(); partition.scopes.len()];
    // An origin can have several edges and hundreds of chunks in the
    // same runtime. Compute its distinct destinations once for this target.
    let mut destinations = IdentifierMap::default();
    let mut last_origin = vec![None; partition.scopes.len()];
    for edge in compilation.get_module_graph().get_incoming_connections(&id) {
      let Some(origin) = edge.original_module_identifier else {
        return Vec::new();
      };
      let slots = destinations.entry(origin).or_insert_with(|| {
        let mut scope_indices = SmallVec::<[usize; 2]>::new();
        if cg.get_number_of_module_chunks(origin) != 0 {
          for spec in cg.get_module_runtimes_iter(origin, &artifact.chunk_by_ukey) {
            for r in spec.iter() {
              if let Some(&i) = partition.by_runtime.get(r)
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
      for &i in slots.iter() {
        rows[i].push(edge);
      }
    }
    partition
      .scopes
      .iter()
      .zip(rows)
      .map(|(scope, row)| {
        self.eligible_importers(
          id,
          &scope.runtime,
          Placement::Scoped(scopes, &scope.chunks),
          &mut row.into_iter(),
          seen,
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
  ) -> VertexList {
    let compilation = self.compilation;
    let mg = compilation.get_module_graph();
    let cg = &compilation.build_chunk_graph_artifact.chunk_graph;
    if runtime.is_empty() {
      return VertexList::new();
    }
    let mut conditions = EdgeConditions::default();
    let mut importers = VertexList::new();
    let mut pending = SmallVec::<[ModuleIdentifier; 2]>::new();
    seen.clear();
    for edge in incoming {
      if edge.original_module_identifier.is_none() && matches!(placement, Placement::Shared(_)) {
        return VertexList::new();
      }
      let dep = mg.dependency_by_id(&edge.dependency_id);
      let (active, partial) = conditions.evaluate(compilation, runtime, edge, dep);
      // The shared pass must prove equivalence before dropping a row.
      // The scoped pass may accept a guarded use alongside an unconditional one.
      if partial && (!active.is_true() || matches!(placement, Placement::Shared(_))) {
        return VertexList::new();
      }
      if active.is_false() {
        continue;
      }
      let Some(origin) = edge.original_module_identifier else {
        return VertexList::new();
      };
      if !active.is_true()
        || !is_esm_dep_like(dep)
        || dep.get_phase().is_defer()
        || edge.resolved_original_module_identifier != Some(origin)
      {
        if cg.get_number_of_module_chunks(origin) == 0 {
          continue;
        }
        return VertexList::new();
      }
      // A non-ESM self-reference (for example CSS composition) may still
      // require the module's own factory at runtime.
      if origin == id || seen.contains(&origin) {
        continue;
      }
      let Some(other) = cg.try_get_module_chunks(&origin).filter(|c| !c.is_empty()) else {
        continue;
      };
      let Some(&module) = self.candidates.index.get(&origin) else {
        return VertexList::new();
      };
      let parent = match placement {
        Placement::Shared(chunks) => same_chunks(chunks, other).then_some(module),
        Placement::Scoped(scopes, chunks) => scopes.importer_vertex(module, chunks, other),
      };
      let Some(parent) = parent else {
        return VertexList::new();
      };

      // Code generation coalesces imports by origin and target. Require
      // one independently usable edge covering every runtime per origin.
      // An additional guarded use does not narrow that edge's coverage.
      if partial || !self.can_reference_exports(module, dep) {
        pending.push(origin);
        continue;
      }
      seen.insert(origin);
      importers.push(parent);
    }
    if pending.iter().any(|id| !seen.contains(id)) {
      return VertexList::new();
    }
    importers
  }

  // An unknown export surface can still forward statically named bindings.
  fn can_reference_exports(&self, index: u32, dep: &dyn Dependency) -> bool {
    let compilation = self.compilation;
    let mg = compilation.get_module_graph();
    self.candidates.modules[index as usize].exports_known
      || self.candidates.empty_star_exports.contains(dep.id())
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

/// Per-target state shared by all incoming edges in one placement.
#[derive(Default)]
struct EdgeConditions {
  // ESM side-effect imports test the target alone, regardless of the origin.
  side_effect: Option<ConnectionState>,
  singletons: Option<Vec<RuntimeSpec>>,
}

impl EdgeConditions {
  // An edge active for a set of runtimes can be inactive for one of them.
  fn evaluate(
    &mut self,
    compilation: &Compilation,
    runtime: &RuntimeSpec,
    edge: &ModuleGraphConnection,
    dep: &dyn Dependency,
  ) -> (ConnectionState, bool) {
    let mg = compilation.get_module_graph();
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

    let invariant = edge.conditional
      && dep
        .downcast_ref::<crate::dependency::ESMImportSideEffectDependency>()
        .is_some();
    let active = if invariant {
      *self.side_effect.get_or_insert_with(|| state(runtime))
    } else {
      state(runtime)
    };
    let partial = if edge.conditional && !invariant && runtime.len() > 1 {
      let specs = self.singletons.get_or_insert_with(|| {
        runtime
          .iter()
          .map(|&r| RuntimeSpec::from_iter([r]))
          .collect::<Vec<_>>()
      });
      specs.iter().any(|spec| state(spec) != active)
    } else {
      false
    };
    (active, partial)
  }
}
