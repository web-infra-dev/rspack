//! Determine separately whether a module can expose a group's exports (root)
//! and whether it can give up its own factory (inner).
use std::{borrow::Cow, sync::Arc};

use rayon::prelude::*;
use rspack_collections::{IdentifierMap, IdentifierSet};
use rspack_core::{
  Compilation, ConstDependency, Dependency, DependencyId, DependencyType, ExportInfoData,
  ExportMode, ExportProvided, ExportsInfoArtifact, GetTargetResult, ImportPhase, ModuleGraph,
  ModuleGraphCacheArtifact, ModuleIdentifier, NormalModule, OptimizationBailoutItem,
  SideEffectsStateArtifact, get_target,
};
use rspack_util::concat_string;
use rustc_hash::FxHashSet as HashSet;

use crate::{
  dependency::ESMExportImportedSpecifierDependency,
  parser_and_generator::JavaScriptParserAndGenerator,
};

#[derive(Debug)]
pub(super) struct InnerBailout {
  pub(super) module: ModuleIdentifier,
  pub(super) message: Cow<'static, str>,
}

pub(super) type InnerBailouts = IdentifierMap<Arc<InnerBailout>>;

pub(super) struct CandidateSelection {
  pub(super) nodes: Vec<Node>,
  pub(super) empty_star_exports: HashSet<DependencyId>,
  pub(super) inner_bailouts: InnerBailouts,
}

pub(super) struct Node {
  pub(super) id: ModuleIdentifier,
  pub(super) can_be_root: bool,
  pub(super) can_be_inner: bool,
  /// Set only after the planner validates the final groups.
  pub(super) grouped: bool,
  // Named imports from a module with a known export surface need no further check.
  pub(super) exports_known: bool,
}

struct CandidateCheck {
  node: Node,
  reasons: Vec<Cow<'static, str>>,
}

pub(super) fn select_candidates(compilation: &mut Compilation) -> CandidateSelection {
  let module_graph = compilation.get_module_graph();

  let module_identifiers: Vec<_> = module_graph
    .module_graph_modules()
    .map(|(k, _)| *k)
    .collect();
  let safe_unknown_empty_commonjs_modules = get_unknown_empty_commonjs_candidates(
    &module_identifiers,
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

  let results: Vec<_> = module_identifiers
    .into_par_iter()
    .map(|id| {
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
      (node, messages, reason)
    })
    .collect();

  // Build messages in parallel and transfer each vector into the graph only once.
  let module_graph = compilation.get_module_graph_mut();
  let mut nodes = Vec::with_capacity(results.len());
  let mut inner_bailouts =
    InnerBailouts::with_capacity_and_hasher(results.len() / 4, Default::default());
  for (node, messages, reason) in results {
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
      nodes.push(node);
    }
  }

  CandidateSelection {
    nodes,
    empty_star_exports,
    inner_bailouts,
  }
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
    grouped: false,
    exports_known: false,
  };
  let mut reasons = Vec::new();
  let reject = |reason| CandidateCheck {
    node: Node {
      id: module_identifier,
      can_be_root: false,
      can_be_inner: false,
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
  if chunk_graph.get_number_of_module_chunks(module_identifier) == 0 {
    return reject("Module is not in any chunk".into());
  }

  match check_exports(compilation, module_identifier, empty_star_exports) {
    ExportSurface::Unresolved(reason) => return reject(reason.into()),
    ExportSurface::Dynamic(reason) => {
      node.can_be_root = false;
      reasons.push(reason.into());
    }
    ExportSurface::Static => {}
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
  module_identifiers: &[ModuleIdentifier],
  module_graph: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  side_effects_state_artifact: &SideEffectsStateArtifact,
  exports_info_artifact: &ExportsInfoArtifact,
) -> IdentifierSet {
  module_identifiers
    .par_iter()
    .with_min_len(256)
    .filter_map(|module_identifier| {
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
