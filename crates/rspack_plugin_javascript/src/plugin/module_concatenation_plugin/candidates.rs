//! Check the two independent roles of a module before inspecting its importers.
mod empty_commonjs;

use std::sync::OnceLock;

use rspack_collections::{IdentifierMap, IdentifierSet, SsoHashSet};
use rspack_core::{
  ChunkUkey, Compilation, ConcatenationBailout, DependencyId, ExportInfoData, ExportProvided,
  ExportsInfoArtifact, GetTargetResult, ModuleGraph, ModuleIdentifier, NormalModule,
  OptimizationBailoutItem, get_target,
};
use rustc_hash::FxHashSet as HashSet;

use self::empty_commonjs::{empty_commonjs_modules, empty_star_exports};
use super::batch::map_batches;
use crate::parser_and_generator::JavaScriptParserAndGenerator;

/// Dense module indices are shared by the planner and deferred diagnostics.
pub(super) struct Candidates {
  pub modules: Vec<ModuleCandidate>,
  pub index: IdentifierMap<u32>,
  /// Sorted indices of modules whose copies may join different
  /// concatenation groups across runtimes.
  pub partition_candidates: Vec<u32>,
  pub empty_star_exports: HashSet<DependencyId>,
}

/// A root exposes the group's exports. An inner module gives up its own
/// factory. A candidate can qualify for either role or both.
#[derive(Clone, Copy)]
pub(super) struct ModuleCandidate {
  pub identifier: ModuleIdentifier,
  pub can_be_root: bool,
  pub can_be_inner: bool,
  // Named imports from a module with a known export surface need no further check.
  pub exports_known: bool,
}

struct CandidateEligibility {
  candidate: ModuleCandidate,
  needs_partition_check: bool,
  reason: Option<ConcatenationBailout>,
  entry: bool,
  deferred: bool,
}

impl CandidateEligibility {
  fn record_eligibility_bailouts(self, graph: &mut ModuleGraph) {
    let module = self.candidate.identifier;
    let count =
      usize::from(self.reason.is_some()) + usize::from(self.entry) + usize::from(self.deferred);
    if count == 0 {
      return;
    }
    let bailouts = graph.get_optimization_bailout_mut(&module);
    bailouts.reserve_exact(count);
    let mut add = |reason| bailouts.push(OptimizationBailoutItem::Concatenation { module, reason });
    if let Some(reason) = self.reason {
      add(reason);
    }
    if self.entry {
      add(ConcatenationBailout::Entry);
    }
    if self.deferred {
      add(ConcatenationBailout::Deferred);
    }
  }
}

pub(super) fn select(compilation: &mut Compilation) -> Candidates {
  let module_graph = compilation.get_module_graph();

  let modules: Vec<_> = module_graph
    .module_graph_modules()
    .map(|(&id, _)| (id, module_graph.get_pre_order_index(&id)))
    .collect();
  let empty_commonjs = empty_commonjs_modules(compilation, &modules);
  let empty_star_exports = empty_star_exports(compilation, &empty_commonjs);

  // Only scan star reexports if a candidate has dynamic namespace exports.
  let runtime_star_reexports = OnceLock::new();
  let has_runtime_star_reexports = |id: &ModuleIdentifier| {
    runtime_star_reexports
      .get_or_init(|| {
        get_modules_with_runtime_star_reexports(
          module_graph,
          &compilation.exports_info_artifact,
          &empty_commonjs,
        )
      })
      .contains(id)
  };

  let results = map_batches(modules.len(), 32, |range| {
    modules[range]
      .iter()
      .map(|&(id, pre_order_index)| {
        let check = check_eligibility(
          compilation,
          id,
          empty_commonjs.contains(&id),
          &empty_star_exports,
          &has_runtime_star_reexports,
        );
        (check, pre_order_index)
      })
      .collect()
  });

  let module_graph = compilation.get_module_graph_mut();
  let mut selected = Vec::with_capacity(modules.len());
  for (check, pre_order_index) in results.into_iter().flatten() {
    let module = check.candidate;
    if module.can_be_root || module.can_be_inner {
      selected.push(SelectedCandidate {
        module,
        pre_order_index,
        needs_partition_check: check.needs_partition_check,
      });
    }
    check.record_eligibility_bailouts(module_graph);
  }

  // Assign both indices only once the final candidate order is known.
  let mut candidates = Candidates {
    modules: Vec::with_capacity(selected.len()),
    index: IdentifierMap::with_capacity_and_hasher(selected.len(), Default::default()),
    partition_candidates: Vec::new(),
    empty_star_exports,
  };
  let push = |candidate: &SelectedCandidate| {
    let index = candidates.modules.len() as u32;
    candidates.modules.push(candidate.module);
    candidates.index.insert(candidate.module.identifier, index);
    if candidate.needs_partition_check {
      candidates.partition_candidates.push(index);
    }
  };
  if let Some(slots) = preorder_slots(&selected) {
    slots.into_iter().flatten().for_each(push);
  } else {
    selected.iter().for_each(push);
  }
  candidates
}

struct SelectedCandidate {
  module: ModuleCandidate,
  pre_order_index: Option<u32>,
  needs_partition_check: bool,
}

// Visit importers first when possible. Sparse, missing or duplicate pre-order
// indices fall back to the original order without changing candidate membership.
fn preorder_slots(candidates: &[SelectedCandidate]) -> Option<Vec<Option<&SelectedCandidate>>> {
  let last = candidates
    .iter()
    .filter_map(|candidate| candidate.pre_order_index)
    .max()? as usize;
  if last >= candidates.len() * 2 {
    return None;
  }
  let mut slots = vec![None; last + 1];
  for candidate in candidates {
    let index = candidate.pre_order_index? as usize;
    if slots[index].replace(candidate).is_some() {
      return None;
    }
  }
  Some(slots)
}

/// Collects the modules to which `export *` adds names that are only known at runtime, either
/// directly or through further ES modules.
///
/// Starts from the modules that reexport such names directly and only follows `export *` edges, each
/// at most once, so neither long barrel chains nor other connections make it slow.
fn get_modules_with_runtime_star_reexports(
  module_graph: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
  safe_unknown_empty_commonjs_modules: &IdentifierSet,
) -> IdentifierSet {
  let has_unknown_exports = |module_id: &ModuleIdentifier| {
    matches!(
      exports_info_artifact
        .get_exports_info_data(module_id)
        .other_exports_info()
        .provided(),
      Some(ExportProvided::Unknown)
    )
  };

  let mut result = IdentifierSet::default();
  let mut queue = vec![];
  // ES modules with unknown exports, and the modules that reexport them with `export *`.
  let mut reexported_by: IdentifierMap<Vec<ModuleIdentifier>> = IdentifierMap::default();
  for (module_id, module) in module_graph.modules() {
    for dependency_id in &module.build_info().all_star_exports {
      let Some(target) = module_graph.get_module_by_dependency_id(dependency_id) else {
        continue;
      };
      let target_id = target.identifier();
      if !has_unknown_exports(&target_id) {
        continue;
      }
      if target.build_meta().esm() {
        reexported_by.entry(target_id).or_default().push(*module_id);
      } else if !safe_unknown_empty_commonjs_modules.contains(&target_id)
        && result.insert(*module_id)
      {
        queue.push(*module_id);
      }
    }
  }
  while let Some(module_id) = queue.pop() {
    for origin_id in reexported_by.get(&module_id).into_iter().flatten() {
      if result.insert(*origin_id) {
        queue.push(*origin_id);
      }
    }
  }
  result
}

fn check_eligibility(
  compilation: &Compilation,
  module_identifier: ModuleIdentifier,
  empty_commonjs: bool,
  empty_star_exports: &HashSet<DependencyId>,
  has_runtime_star_reexports: &impl Fn(&ModuleIdentifier) -> bool,
) -> CandidateEligibility {
  let rejected = ModuleCandidate {
    identifier: module_identifier,
    can_be_root: false,
    can_be_inner: false,
    exports_known: false,
  };
  let reject = |reason| CandidateEligibility {
    candidate: rejected,
    needs_partition_check: false,
    reason: Some(reason),
    entry: false,
    deferred: false,
  };
  let chunk_graph = &compilation.build_chunk_graph_artifact.chunk_graph;
  let module_graph = compilation.get_module_graph();
  let module = module_graph
    .module_by_identifier(&module_identifier)
    .expect("should have module");
  // Custom generators retain their own bailout checks; this exception belongs to JS only.
  let bailout = if empty_commonjs
    && let Some(generator) = module.downcast_ref::<NormalModule>().and_then(|module| {
      module
        .parser_and_generator()
        .as_any()
        .downcast_ref::<JavaScriptParserAndGenerator>()
    }) {
    generator.concatenation_bailout_reason(module.as_ref(), true)
  } else {
    module.get_concatenation_bailout_reason(module_graph, chunk_graph)
  };

  if let Some(reason) = bailout {
    return reject(reason);
  }
  if ModuleGraph::is_async(&compilation.async_modules_artifact, &module_identifier) {
    return reject(ConcatenationBailout::Async);
  }
  if !module.build_info().strict {
    return reject(ConcatenationBailout::NotStrict);
  }
  let Some(chunks) = chunk_graph
    .try_get_module_chunks(&module_identifier)
    .filter(|chunks| !chunks.is_empty())
  else {
    return reject(ConcatenationBailout::NoChunks);
  };

  let exports_info = compilation
    .exports_info_artifact
    .get_exports_info_data(&module_identifier);
  let mut unresolved = Vec::new();
  let mut dynamic = Vec::new();
  let mut needs_namespace = false;
  // A missing star export of a validated empty target is omitted by code generation.
  for export_info in exports_info.get_relevant_exports(None) {
    if export_info.is_reexport()
      && !matches!(
        get_target(
          export_info,
          module_graph,
          &compilation.exports_info_artifact,
          &|_| true,
        ),
        Some(GetTargetResult::Target(_))
      )
      && !is_empty_star_export(export_info, empty_star_exports)
    {
      unresolved.push(export_info.id());
    } else if unresolved.is_empty()
      && !matches!(export_info.provided(), Some(ExportProvided::Provided))
      && !is_empty_star_export(export_info, empty_star_exports)
    {
      // Inner modules build their namespace from static names only.
      if export_info.name().is_none() && !module.build_info().all_star_exports.is_empty() {
        needs_namespace = has_runtime_star_reexports(&module_identifier);
      }
      dynamic.push(export_info.id());
    }
  }
  if !unresolved.is_empty() {
    return reject(ConcatenationBailout::UnresolvedReexports(unresolved));
  }
  let entry = chunk_graph.is_entry_module(&module_identifier);
  let deferred = compilation.options.experiments.defer_import
    && module_graph.is_deferred(
      &compilation.imported_by_defer_modules_artifact,
      &module_identifier,
    );
  CandidateEligibility {
    candidate: ModuleCandidate {
      identifier: module_identifier,
      can_be_root: !empty_commonjs && dynamic.is_empty(),
      can_be_inner: !entry && !deferred && !needs_namespace,
      exports_known: matches!(
        exports_info.other_exports_info().provided(),
        Some(ExportProvided::NotProvided)
      ),
    },
    needs_partition_check: may_have_independent_copies(compilation, chunks),
    reason: (!dynamic.is_empty()).then_some(ConcatenationBailout::DynamicExports(dynamic)),
    entry,
    deferred,
  }
}

// A single chunk covering all runtimes ties every copy to the same factory.
// Only test the first chunk here. The partitioner resolves transitive overlap.
fn may_have_independent_copies(compilation: &Compilation, chunks: &SsoHashSet<ChunkUkey>) -> bool {
  if chunks.len() < 2 {
    return false;
  }
  let by_key = &compilation.build_chunk_graph_artifact.chunk_by_ukey;
  let mut runtimes = chunks.iter().map(|key| by_key.expect_get(key).runtime());
  let first = runtimes.next().expect("multiple chunks");
  runtimes.any(|other| !other.is_subset(first))
}

fn is_empty_star_export(
  export_info: &ExportInfoData,
  dependencies: &HashSet<DependencyId>,
) -> bool {
  if dependencies.is_empty() {
    return false;
  }
  let targets = export_info.get_max_target();
  !targets.is_empty()
    && targets.values().all(|target| {
      target
        .dependency
        .is_some_and(|dependency| dependencies.contains(&dependency))
    })
}
