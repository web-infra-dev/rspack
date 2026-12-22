//! Build the importer graph, group modules and handle existing entry-local copies.
use rayon::prelude::*;
use rspack_collections::{IdentifierMap, IdentifierSet};
use rspack_core::{
  ChunkUkey, Compilation, Dependency, DependencyId, ExportProvided, ModuleGraphConnection,
  ModuleIdentifier, RuntimeCondition, RuntimeSpec, concatenated_module::is_esm_dep_like,
  filter_runtime,
};
use rustc_hash::{FxHashMap, FxHashSet as HashSet};
use smallvec::SmallVec;

use super::{
  ConcatConfiguration,
  scc::{Edges, assign_groups},
  selection::Node,
};

type Groups = FxHashMap<u32, ConcatConfiguration>;

pub(super) fn plan(
  compilation: &Compilation,
  nodes: &mut [Node],
  empty_star_exports: &HashSet<DependencyId>,
) -> Vec<ConcatConfiguration> {
  // Reserve u32::MAX for modules that have not yet been assigned.
  let count = u32::try_from(nodes.len()).expect("too many modules for concatenation");
  let indices = nodes.iter().zip(0..count).map(|(n, i)| (n.id, i)).collect();

  let graph = ImportGraph {
    compilation,
    indices,
    empty_star_exports,
  };

  let owners = assign_groups(&graph.collect_importers(nodes));
  let mut groups = Groups::default();
  for (i, &root) in owners.iter().enumerate() {
    if root as usize != i && nodes[root as usize].can_be_root {
      groups
        .entry(root)
        .or_insert_with(|| new_group(compilation, nodes[root as usize].id))
        .add(nodes[i].id);
    }
  }
  graph.add_entry_copies(nodes, &owners, &mut groups);
  let mut groups = groups.into_values().collect::<Vec<_>>();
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
  groups.sort_unstable_by_key(|g| g.root_module);
  groups
}

fn new_group(compilation: &Compilation, id: ModuleIdentifier) -> ConcatConfiguration {
  let artifact = &compilation.build_chunk_graph_artifact;
  let cg = &artifact.chunk_graph;
  let runtime =
    RuntimeSpec::from_runtimes(cg.get_module_runtimes_iter(id, &artifact.chunk_by_ukey));
  let exports = compilation.exports_info_artifact.get_exports_info_data(&id);
  let active_runtime = match filter_runtime(Some(&runtime), |r| exports.is_module_used(r)) {
    RuntimeCondition::Boolean(true) => Some(runtime),
    RuntimeCondition::Boolean(false) => None,
    RuntimeCondition::Spec(spec) => Some(spec),
  };
  ConcatConfiguration::new(id, active_runtime)
}

struct ImportGraph<'a> {
  compilation: &'a Compilation,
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
    let artifact = &compilation.build_chunk_graph_artifact;
    let cg = &artifact.chunk_graph;
    nodes
      .par_iter()
      .with_min_len(64)
      .map_init(IdentifierSet::default, |seen, node| {
        if !node.can_be_inner {
          return Edges::new();
        }
        let id = node.id;
        // A single chunk already owns exactly the runtime set we need.
        let chunks = cg.get_module_chunks(id);
        let merged;
        let runtime = if chunks.len() == 1 {
          artifact
            .chunk_by_ukey
            .expect_get(chunks.iter().next().expect("one chunk"))
            .runtime()
        } else {
          merged =
            RuntimeSpec::from_runtimes(cg.get_module_runtimes_iter(id, &artifact.chunk_by_ukey));
          &merged
        };
        self.importers(id, runtime, None, mg.get_incoming_connections(&id), seen)
      })
      .collect()
  }

  // A blocked module may still absorb its dependencies, but cannot become
  // an inner module itself. Never cross a factory boundary within a runtime.
  fn importers<'a>(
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
    let mut parents = Edges::new();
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
      let active = state(runtime);
      if edge.conditional && runtime.len() > 1 {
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
      let dep = mg.dependency_by_id(&edge.dependency_id);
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
          other.len() == 1 && other.contains(&copy.chunk)
        }
        None => {
          let chunks = cg.get_module_chunks(id);
          other.len() == chunks.len() && other.is_subset(chunks)
        }
      };
      if !colocated {
        return Edges::new();
      }

      if !self.can_reference_exports(origin, dep) {
        // A separate import from the same module may name the binding.
        pending.push(origin);
        continue;
      }
      seen.insert(origin);
      parents.push(i);
    }
    if pending.iter().any(|id| !seen.contains(id)) {
      return Edges::new();
    }
    parents
  }

  // An unknown export surface can still forward statically named bindings.
  fn can_reference_exports(&self, origin: ModuleIdentifier, dep: &dyn Dependency) -> bool {
    let compilation = self.compilation;
    let mg = compilation.get_module_graph();
    let known = matches!(
      compilation
        .exports_info_artifact
        .get_exports_info_data(&origin)
        .other_exports_info()
        .provided(),
      Some(ExportProvided::NotProvided)
    );
    known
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

  // Entry chunks can already contain separate copies of a module. Partition
  // incoming edges by runtime so a require in one entry does not block ESM
  // concatenation in another. Never create a new copy or split a shared root.
  fn add_entry_copies(&self, nodes: &[Node], owners: &[u32], groups: &mut Groups) {
    let compilation = self.compilation;
    let mg = compilation.get_module_graph();
    let artifact = &compilation.build_chunk_graph_artifact;
    let cg = &artifact.chunk_graph;
    let mut seen = IdentifierSet::default();
    let mut destinations = SmallVec::<[u32; 2]>::new();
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
      destinations.clear();
      for (key, edges) in local {
        let runtime = artifact.chunk_by_ukey.expect_get(&key).runtime();
        let copy = EntryCopy {
          chunk: key,
          group: source,
        };
        let parents = self.importers(id, runtime, Some(&copy), edges.into_iter(), &mut seen);
        let Some(&first) = parents.first() else {
          continue;
        };
        let root = owners[first as usize];
        if nodes[root as usize].can_be_root && parents.iter().all(|&p| owners[p as usize] == root) {
          destinations.push(root);
        }
      }

      // All members of a planned group share the same chunk set. Applying it
      // replaces its root in every chunk, so move the whole group or keep it
      // intact. A standalone module can still be inlined in just one entry.
      if destinations.is_empty() || (source.is_some() && destinations.len() != chunks.len()) {
        continue;
      }
      let source = groups.remove(&(i as u32));
      for &root in &destinations {
        let target = groups
          .entry(root)
          .or_insert_with(|| new_group(compilation, nodes[root as usize].id));
        if let Some(group) = &source {
          target.modules.extend(group.modules.iter().copied());
        } else {
          target.add(id);
        }
      }
    }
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
