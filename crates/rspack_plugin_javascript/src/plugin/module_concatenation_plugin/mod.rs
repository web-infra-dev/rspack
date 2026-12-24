//! Module concatenation keeps one externally visible root per group.
//! Selection and planning inspect the original graph. Record diagnostics
//! before replacing any modules, while the original connections still exist.
mod apply;
mod bailout;
mod topological;

use std::{borrow::Cow, sync::Arc};

use rspack_collections::{IdentifierIndexSet, IdentifierMap, IdentifierSet, SsoHashSet};
use rspack_core::{
  ChunkUkey, Compilation, CompilationOptimizeChunkModules, ConstDependency, Dependency,
  DependencyId, DependencyType, ExportInfoData, ExportMode, ExportProvided, ExportsInfoArtifact,
  GetTargetResult, ImportPhase, Logger, ModuleGraph, ModuleGraphCacheArtifact, ModuleIdentifier,
  NormalModule, OptimizationBailoutItem, Plugin, RuntimeSpec, SideEffectsStateArtifact, get_target,
  incremental::IncrementalPasses,
};
use rspack_error::Result;
use rspack_hook::{plugin, plugin_hook};
use rspack_util::concat_string;
use rustc_hash::FxHashSet as HashSet;

use crate::{
  dependency::ESMExportImportedSpecifierDependency,
  parser_and_generator::JavaScriptParserAndGenerator,
};

#[plugin]
#[derive(Debug, Default)]
pub struct ModuleConcatenationPlugin;

impl ModuleConcatenationPlugin {
  fn concatenate_modules(&self, compilation: &mut Compilation) {
    let logger = compilation.get_logger("rspack.ModuleConcatenationPlugin");
    let total = logger.time("concatenate modules");

    let start = logger.time("select relevant modules");
    let mut candidates = select_candidates(compilation);
    logger.time_end(start);

    let start = logger.time("find modules to concatenate");
    let groups = topological::plan_groups(
      compilation,
      &mut candidates.nodes,
      &candidates.empty_star_exports,
      &logger,
    );
    logger.time_end(start);

    let start = logger.time("record concatenation bailouts");
    bailout::record_bailouts(
      compilation,
      &candidates.nodes,
      &candidates.inner_bailouts,
      &groups,
    );
    logger.time_end(start);
    drop(candidates);

    if !groups.is_empty() {
      apply::apply_groups(compilation, groups, &logger);
    }
    logger.time_end(total);
  }
}

#[plugin_hook(CompilationOptimizeChunkModules for ModuleConcatenationPlugin)]
async fn optimize_chunk_modules(&self, compilation: &mut Compilation) -> Result<Option<bool>> {
  if let Some(diagnostic) = compilation.incremental.disable_passes(
    IncrementalPasses::MODULES_HASHES
    | IncrementalPasses::MODULE_IDS
    | IncrementalPasses::CHUNK_IDS
    | IncrementalPasses::CHUNKS_RUNTIME_REQUIREMENTS
    | IncrementalPasses::CHUNKS_HASHES,
    "ModuleConcatenationPlugin (optimization.concatenateModules = true)",
    "it requires calculating the modules that can be concatenated based on all the modules, which is a global effect",
  ) && let Some(diagnostic) = diagnostic {
      compilation.push_diagnostic(diagnostic);
  }

  self.concatenate_modules(compilation);

  Ok(None)
}

impl Plugin for ModuleConcatenationPlugin {
  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx
      .compilation_hooks
      .optimize_chunk_modules
      .tap(optimize_chunk_modules::new(self));
    Ok(())
  }
}

// Bound the number of tasks while leaving room to balance uneven importer
// counts. Use the same batch boundaries for dense and sparse phases.
fn batch_width(len: usize, min_len: usize) -> usize {
  let threads = rayon::current_num_threads();
  if threads == 1 {
    return len.max(1);
  }
  len.div_ceil(threads * 8).max(min_len)
}

fn for_each_batch<T: Send>(rows: &mut [T], min_len: usize, run: impl Fn(usize, &mut [T]) + Sync) {
  let width = batch_width(rows.len(), min_len);
  if rows.len() <= width {
    run(0, rows);
    return;
  }
  rayon::in_place_scope(|scope| {
    let run = &run;
    for (i, chunk) in rows.chunks_mut(width).enumerate() {
      scope.spawn(move |_| run(i * width, chunk));
    }
  });
}

// Keep each worker's results in input order. Consumers that only need
// one pass can drain the batches without copying them into a single vector.
fn map_batches<T: Send>(
  len: usize,
  min_len: usize,
  run: impl Fn(std::ops::Range<usize>) -> Vec<T> + Sync,
) -> Vec<Vec<T>> {
  let width = batch_width(len, min_len);
  let mut output: Vec<_> = (0..len.div_ceil(width)).map(|_| Vec::new()).collect();
  for_each_batch(&mut output, 1, |offset, batches| {
    for (i, batch) in batches.iter_mut().enumerate() {
      let start = (offset + i) * width;
      *batch = run(start..(start + width).min(len));
    }
  });
  output
}

fn filter_map_batches<I: Sync, T: Send>(
  input: &[I],
  min_len: usize,
  map: impl Fn(&I) -> Option<T> + Sync,
) -> Vec<T> {
  if input.len() <= min_len {
    return input.iter().filter_map(map).collect();
  }
  map_batches(input.len(), min_len, |range| {
    input[range].iter().filter_map(&map).collect()
  })
  .into_iter()
  .flatten()
  .collect()
}

/// A single factory and its members, including the root itself.
#[derive(Debug, Clone)]
pub struct ConcatConfiguration {
  pub root_module: ModuleIdentifier,
  runtime: Option<RuntimeSpec>,
  modules: IdentifierIndexSet,
  // A root may be an inner module in independent runtimes. Only replace
  // its factory in the chunks where it is still a root.
  placement: Option<Box<SsoHashSet<ChunkUkey>>>,
}

impl ConcatConfiguration {
  pub fn new(root_module: ModuleIdentifier, runtime: Option<RuntimeSpec>) -> Self {
    Self::with_capacity(root_module, runtime, 1)
  }

  fn with_capacity(
    root_module: ModuleIdentifier,
    runtime: Option<RuntimeSpec>,
    capacity: usize,
  ) -> Self {
    let mut modules = IdentifierIndexSet::with_capacity_and_hasher(capacity, Default::default());
    modules.insert(root_module);

    ConcatConfiguration {
      root_module,
      runtime,
      modules,
      placement: None,
    }
  }
}

// A module can appear in many async chunks sharing the same runtime.
// Borrow the first set if it already covers the union. Compare members
// directly because distinct runtime names can share a joined runtime key.
fn module_runtime(compilation: &Compilation, id: ModuleIdentifier) -> Cow<'_, RuntimeSpec> {
  let artifact = &compilation.build_chunk_graph_artifact;
  let runtimes = || {
    artifact
      .chunk_graph
      .get_module_runtimes_iter(id, &artifact.chunk_by_ukey)
  };
  let mut iter = runtimes();
  if let Some(first) = iter.next()
    && iter.all(|other| other.is_subset(first))
  {
    return Cow::Borrowed(first);
  }
  Cow::Owned(RuntimeSpec::from_runtimes(runtimes()))
}

#[derive(Debug)]
struct InnerBailout {
  module: ModuleIdentifier,
  message: Cow<'static, str>,
}

type InnerBailouts = IdentifierMap<Arc<InnerBailout>>;

struct CandidateSelection {
  nodes: Vec<Node>,
  empty_star_exports: HashSet<DependencyId>,
  inner_bailouts: InnerBailouts,
}

/// A root exposes the group's exports. An inner module gives up its own
/// factory. A candidate can qualify for either role or both.
/// Copy the identifier and flags into pre-order slots so the original
/// sequence stays intact until all indices have been validated.
#[derive(Clone, Copy)]
struct Node {
  id: ModuleIdentifier,
  can_be_root: bool,
  can_be_inner: bool,
  may_need_scopes: bool,
  /// Set only after the planner validates the final groups.
  grouped: bool,
  // Named imports from a module with a known export surface need no further check.
  exports_known: bool,
}

struct CandidateCheck {
  node: Node,
  reasons: Vec<Cow<'static, str>>,
}

fn select_candidates(compilation: &mut Compilation) -> CandidateSelection {
  let module_graph = compilation.get_module_graph();

  let modules: Vec<_> = module_graph
    .module_graph_modules()
    .map(|(&id, module)| (id, module.pre_order_index()))
    .collect();
  let safe_unknown_empty_commonjs_modules = get_unknown_empty_commonjs_candidates(
    &modules,
    module_graph,
    &compilation.module_graph_cache_artifact,
    &compilation
      .build_module_graph_artifact
      .side_effects_state_artifact,
    &compilation.exports_info_artifact,
  );
  let empty_star_exports = get_empty_star_exports(
    module_graph,
    &compilation.module_graph_cache_artifact,
    &safe_unknown_empty_commonjs_modules,
    &compilation.exports_info_artifact,
  );

  let results = map_batches(modules.len(), 32, |range| {
    modules[range]
      .iter()
      .map(|&(id, pre_order_index)| {
        let CandidateCheck { node, mut reasons } = check_eligibility(
          compilation,
          id,
          safe_unknown_empty_commonjs_modules.contains(&id),
          &empty_star_exports,
        );
        let messages = reasons
          .iter()
          .map(|r| {
            OptimizationBailoutItem::Message(concat_string!("ModuleConcatenation bailout: ", r))
          })
          .collect::<Vec<_>>();
        let reason = if node.can_be_inner {
          None
        } else {
          reasons.pop().map(|message| {
            Arc::new(InnerBailout {
              module: id,
              message,
            })
          })
        };
        (node, pre_order_index, messages, reason)
      })
      .collect()
  });

  // Build messages in parallel and transfer each vector into the graph only once.
  let module_graph = compilation.get_module_graph_mut();
  let mut candidates = Vec::with_capacity(modules.len());
  let mut inner_bailouts =
    InnerBailouts::with_capacity_and_hasher(modules.len() / 4, Default::default());
  for (node, pre_order_index, messages, reason) in results.into_iter().flatten() {
    if !messages.is_empty() {
      let bailouts = module_graph.get_optimization_bailout_mut(&node.id);
      if bailouts.is_empty() {
        *bailouts = messages;
      } else {
        bailouts.extend(messages);
      }
      if let Some(reason) = reason {
        inner_bailouts.insert(node.id, reason);
      }
    }
    if node.can_be_root || node.can_be_inner {
      candidates.push((node, pre_order_index));
    }
  }

  CandidateSelection {
    nodes: order_candidates(candidates),
    empty_star_exports,
    inner_bailouts,
  }
}

// Visit importers before their dependencies more often, so more group roots
// can be resolved without DFS. Pre-order is only a layout hint.
fn order_candidates(candidates: Vec<(Node, Option<u32>)>) -> Vec<Node> {
  // Indices span the whole module graph. Bound scratch space by the number
  // of candidates and keep the original order for sparse or invalid indices.
  let last = candidates
    .iter()
    .filter_map(|(_, index)| *index)
    .max()
    .unwrap_or(0) as usize;
  if last < candidates.len() * 2 {
    let mut slots = vec![None; last + 1];
    let valid = candidates
      .iter()
      .all(|&(node, index)| index.is_some_and(|i| slots[i as usize].replace(node).is_none()));
    if valid {
      return slots.into_iter().flatten().collect();
    }
  }
  candidates.into_iter().map(|(node, _)| node).collect()
}

fn check_eligibility(
  compilation: &Compilation,
  module_identifier: ModuleIdentifier,
  empty_commonjs: bool,
  empty_star_exports: &HashSet<DependencyId>,
) -> CandidateCheck {
  let mut node = Node {
    id: module_identifier,
    can_be_root: !empty_commonjs,
    can_be_inner: true,
    may_need_scopes: false,
    grouped: false,
    exports_known: false,
  };
  let mut reasons = Vec::new();
  let reject = |reason| CandidateCheck {
    node: Node {
      id: module_identifier,
      can_be_root: false,
      can_be_inner: false,
      may_need_scopes: false,
      grouped: false,
      exports_known: false,
    },
    reasons: vec![reason],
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
    module.get_concatenation_bailout_reason(
      module_graph,
      &compilation.build_chunk_graph_artifact.chunk_graph,
    )
  };

  if let Some(reason) = bailout {
    return reject(reason);
  }
  if ModuleGraph::is_async(&compilation.async_modules_artifact, &module_identifier) {
    return reject("Module is async".into());
  }
  if !module.build_info().strict {
    return reject("Module is not in strict mode".into());
  }
  let Some(chunks) = chunk_graph
    .try_get_module_chunks(&module_identifier)
    .filter(|chunks| !chunks.is_empty())
  else {
    return reject("Module is not in any chunk".into());
  };

  match check_exports(compilation, module_identifier, empty_star_exports) {
    ExportSurface::Unresolved(reason) => return reject(reason.into()),
    ExportSurface::Dynamic(reason) => {
      node.can_be_root = false;
      reasons.push(reason.into());
    }
    ExportSurface::Static => {}
  }
  // Check for independent copies while the chunk set is already available.
  // If one chunk covers every runtime, all copies must agree on one owner.
  if chunks.len() > 1 {
    let runtime = |key| {
      compilation
        .build_chunk_graph_artifact
        .chunk_by_ukey
        .expect_get(key)
        .runtime()
    };
    let mut keys = chunks.iter();
    let first = runtime(keys.next().expect("multiple chunks"));
    node.may_need_scopes = keys.any(|key| !runtime(key).is_subset(first));
  }
  node.exports_known = matches!(
    compilation
      .exports_info_artifact
      .get_exports_info_data(&module_identifier)
      .other_exports_info()
      .provided(),
    Some(ExportProvided::NotProvided)
  );
  if chunk_graph.is_entry_module(&module_identifier) {
    node.can_be_inner = false;
    reasons.push("Module is an entry point".into());
  }

  if compilation.options.experiments.defer_import
    && module_graph.is_deferred(
      &compilation.imported_by_defer_modules_artifact,
      &module_identifier,
    )
  {
    reasons.push("Module is deferred".into());
    node.can_be_inner = false;
  }

  CandidateCheck { node, reasons }
}

// Dynamic exports prevent a module from being a root. An unresolved
// re-export also prevents the module from becoming an inner member.
enum ExportSurface {
  Static,
  Dynamic(String),
  Unresolved(String),
}

fn check_exports(
  compilation: &Compilation,
  module_identifier: ModuleIdentifier,
  empty_star_exports: &HashSet<DependencyId>,
) -> ExportSurface {
  let module_graph = compilation.get_module_graph();
  let exports_info = compilation
    .exports_info_artifact
    .get_exports_info_data(&module_identifier);
  let relevant_exports = exports_info.get_relevant_exports(None);
  let mut unknown_exports = None;
  let mut unknown_provided_exports = None;
  for export_info in relevant_exports {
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
      && !is_export_info_from_dependencies(export_info, empty_star_exports)
    {
      unknown_exports.get_or_insert_with(Vec::new).push({
        let name = export_info
          .name()
          .map_or_else(|| "other exports".to_string(), |name| name.to_string());
        format!("{} : {}", name, export_info.get_used_info())
      });
    }
    // Code generation omits missing star exports from the validated empty targets.
    // Other unknown exports still need runtime checks and cannot provide a root surface.
    if !matches!(export_info.provided(), Some(ExportProvided::Provided))
      && !is_export_info_from_dependencies(export_info, empty_star_exports)
    {
      unknown_provided_exports.get_or_insert_with(Vec::new).push({
        let name = export_info
          .name()
          .map_or_else(|| "other exports".to_string(), |name| name.to_string());
        format!(
          "{} : {} and {}",
          name,
          export_info.get_provided_info(),
          export_info.get_used_info(),
        )
      });
    }
  }

  if let Some(exports) = unknown_exports {
    ExportSurface::Unresolved(format!(
      "Reexports in this module do not have a static target ({})",
      exports.join(", ")
    ))
  } else if let Some(exports) = unknown_provided_exports {
    ExportSurface::Dynamic(format!(
      "List of module exports is dynamic ({})",
      exports.join(", ")
    ))
  } else {
    ExportSurface::Static
  }
}

fn is_plain_export_star(
  dependency: &ESMExportImportedSpecifierDependency,
  module_graph: &ModuleGraph,
) -> bool {
  dependency.name.is_none() && dependency.get_ids(module_graph).is_empty()
}

fn can_reference_unknown_empty_commonjs_without_wrapper(
  dependency: &dyn Dependency,
  module_graph: &ModuleGraph,
) -> bool {
  if dependency.get_phase() != ImportPhase::Evaluation {
    return false;
  }

  match dependency.dependency_type() {
    // Import declarations and reexports also create their more specific dependencies. Those
    // dependencies below decide whether a binding would require the CommonJS wrapper.
    DependencyType::EsmImport | DependencyType::EsmExportImport => true,
    DependencyType::EsmExportImportedSpecifier => dependency
      .downcast_ref::<ESMExportImportedSpecifierDependency>()
      .is_some_and(|dependency| is_plain_export_star(dependency, module_graph)),
    _ => false,
  }
}

fn is_export_info_from_dependencies(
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

fn get_unknown_empty_commonjs_candidates(
  modules: &[(ModuleIdentifier, Option<u32>)],
  module_graph: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  side_effects_state_artifact: &SideEffectsStateArtifact,
  exports_info_artifact: &ExportsInfoArtifact,
) -> IdentifierSet {
  filter_map_batches(modules, 256, |(module_identifier, _)| {
    let module = module_graph.module_by_identifier(module_identifier)?;
    // Most modules never qualify. Avoid export and incoming-edge analysis for those modules.
    if module.build_info().module_exports_accessed != Some(false)
      || !module.module_type().is_js_auto()
      || module.build_meta().esm()
      || !module.build_info().strict
    {
      return None;
    }
    let exports_info = exports_info_artifact.get_exports_info_data(module_identifier);
    if !matches!(
      exports_info.other_exports_info().provided(),
      Some(ExportProvided::Unknown)
    ) {
      return None;
    }
    // Replacements can inject unwalked factory bindings, e.g. DefinePlugin injecting `exports`.
    // Empty replacements only remove source, including the original strict directive.
    if module
      .build_result()
      .presentational_dependencies
      .iter()
      .any(|dependency| {
        dependency
          .as_any()
          .downcast_ref::<ConstDependency>()
          .is_some_and(|dependency| !dependency.content.is_empty())
      })
    {
      return None;
    }
    let safe_imports = module_graph
      .get_incoming_connections(module_identifier)
      .all(|connection| {
        // Ignore only connections that are inactive in every runtime. A namespace used by
        // another entry must still retain the wrapper, even if unused in this one.
        if !connection.is_active(
          module_graph,
          None,
          module_graph_cache,
          side_effects_state_artifact,
          exports_info_artifact,
        ) {
          return true;
        }
        let dependency = module_graph.dependency_by_id(&connection.dependency_id);
        // A star reexport does not expose the CommonJS object itself. Missing names are
        // omitted from the ESM barrel's surface during concatenation code generation.
        can_reference_unknown_empty_commonjs_without_wrapper(dependency, module_graph)
      });
    safe_imports.then_some(*module_identifier)
  })
  .into_iter()
  .collect()
}

fn get_empty_star_exports(
  module_graph: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  safe_unknown_empty_commonjs_modules: &IdentifierSet,
  exports_info_artifact: &ExportsInfoArtifact,
) -> HashSet<DependencyId> {
  safe_unknown_empty_commonjs_modules
    .iter()
    .flat_map(|module_identifier| module_graph.get_incoming_connections(module_identifier))
    .filter_map(|connection| {
      let dependency = module_graph
        .dependency_by_id(&connection.dependency_id)
        .downcast_ref::<ESMExportImportedSpecifierDependency>()?;
      if dependency.get_phase() != ImportPhase::Evaluation
        || !is_plain_export_star(dependency, module_graph)
        || !matches!(
          dependency.get_mode(
            module_graph,
            None,
            module_graph_cache,
            exports_info_artifact,
          ),
          ExportMode::DynamicReexport(_)
        )
      {
        return None;
      }
      Some(connection.dependency_id)
    })
    .collect()
}
