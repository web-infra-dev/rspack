//! Build the importer graph, group modules and handle existing entry-local copies.
mod entry_copies;

use rayon::prelude::*;
use rspack_collections::{IdentifierMap, IdentifierSet};
use rspack_core::{
  ChunkUkey, Compilation, Dependency, DependencyId, ModuleGraphConnection, ModuleIdentifier,
  RuntimeCondition, RuntimeSpec, concatenated_module::is_esm_dep_like, filter_runtime,
};
use rustc_hash::{FxHashMap, FxHashSet as HashSet};
use smallvec::SmallVec;

use super::{
  ConcatConfiguration, module_runtime,
  scc::{Edges, assign_group_roots},
  selection::Node,
};

type GroupsByRoot = FxHashMap<u32, ConcatConfiguration>;

pub(super) fn plan_groups(
  compilation: &Compilation,
  nodes: &mut [Node],
  empty_star_exports: &HashSet<DependencyId>,
) -> Vec<ConcatConfiguration> {
  // Reserve u32::MAX for modules that have not yet been assigned.
  let count = u32::try_from(nodes.len()).expect("too many modules for concatenation");
  let indices = nodes.iter().zip(0..count).map(|(n, i)| (n.id, i)).collect();

  let graph = ImportGraph {
    compilation,
    exports_known: nodes.iter().map(|n| n.exports_known).collect(),
    indices,
    empty_star_exports,
  };

  let owners = assign_group_roots(&graph.collect_importers(nodes), &|m| {
    nodes[m as usize].can_be_root
  });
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
      let mut group = new_group(compilation, nodes[root as usize].id);
      group.modules.reserve(ids.len());
      group.modules.extend(ids);
      (root, group)
    })
    .collect();
  graph.merge_entry_copies(nodes, &owners, &mut groups);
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
  // Reuse the existing dense index for diagnostics and name prewarming.
  // A module may occur in several groups in independent runtimes.
  for group in &groups {
    for id in &group.modules {
      nodes[graph.indices[id] as usize].grouped = true;
    }
  }
  groups
}

fn new_group(compilation: &Compilation, id: ModuleIdentifier) -> ConcatConfiguration {
  let runtime = module_runtime(compilation, id);
  let exports = compilation.exports_info_artifact.get_exports_info_data(&id);
  let active_runtime = match filter_runtime(Some(&runtime), |r| exports.is_module_used(r)) {
    RuntimeCondition::Boolean(true) => Some(runtime.into_owned()),
    RuntimeCondition::Boolean(false) => None,
    RuntimeCondition::Spec(spec) => Some(spec),
  };
  ConcatConfiguration::new(id, active_runtime)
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
  fn collect_importers(&self, nodes: &[Node]) -> Vec<Edges> {
    let compilation = self.compilation;
    let mg = compilation.get_module_graph();
    nodes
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
      .collect()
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
      if edge.conditional && !invariant && runtime.len() > 1 {
        let specs = individual_runtimes.get_or_insert_with(|| {
          runtime
            .iter()
            .map(|&r| RuntimeSpec::from_iter([r]))
            .collect::<Vec<_>>()
        });
        if specs.iter().any(|spec| state(spec) != active) {
          return Edges::new();
        }
      }
      if active.is_false() {
        continue;
      }
      let Some(origin) = edge.original_module_identifier else {
        return Edges::new();
      };
      if cg.get_number_of_module_chunks(origin) == 0 {
        continue;
      }
      if !active.is_true()
        || !is_esm_dep_like(dep)
        || dep.get_phase().is_defer()
        || edge.resolved_original_module_identifier != Some(origin)
      {
        return Edges::new();
      }
      // A non-ESM self-reference (for example CSS composition) may still
      // require the module's own factory at runtime.
      if origin == id || seen.contains(&origin) {
        continue;
      }
      let Some(&i) = self.indices.get(&origin) else {
        return Edges::new();
      };
      let other = cg.get_module_chunks(origin);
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

      if !self.can_reference_exports(i, dep) {
        // A separate import from the same module may name the binding.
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
}
