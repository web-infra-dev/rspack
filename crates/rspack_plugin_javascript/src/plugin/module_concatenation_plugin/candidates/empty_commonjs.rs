//! A strict CommonJS module with no observed exports can be an inner module
//! when no incoming dependency needs its wrapper. Star reexports also require
//! a final check that both endpoints ended up in the same group.

use rayon::prelude::*;
use rspack_collections::IdentifierSet;
use rspack_core::{
  Compilation, ConstDependency, Dependency, DependencyId, DependencyType, ExportMode,
  ExportProvided, ImportPhase, ModuleGraph, ModuleIdentifier,
};
use rustc_hash::FxHashSet as HashSet;

use crate::dependency::ESMExportImportedSpecifierDependency;

fn is_plain_export_star(
  dependency: &ESMExportImportedSpecifierDependency,
  module_graph: &ModuleGraph,
) -> bool {
  dependency.name.is_none() && dependency.get_ids(module_graph).is_empty()
}

fn can_omit_wrapper(dependency: &dyn Dependency, module_graph: &ModuleGraph) -> bool {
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

pub(super) fn empty_commonjs_modules(
  compilation: &Compilation,
  modules: &[(ModuleIdentifier, Option<u32>)],
) -> IdentifierSet {
  let module_graph = compilation.get_module_graph();
  let exports_info_artifact = &compilation.exports_info_artifact;
  modules
    .par_iter()
    .filter_map(|(module_identifier, _)| {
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
            &compilation.module_graph_cache_artifact,
            &compilation
              .build_module_graph_artifact
              .side_effects_state_artifact,
            exports_info_artifact,
          ) {
            return true;
          }
          let dependency = module_graph.dependency_by_id(&connection.dependency_id);
          // A star reexport does not expose the CommonJS object itself. Missing names are
          // omitted from the ESM barrel's surface during concatenation code generation.
          can_omit_wrapper(dependency, module_graph)
        });
      safe_imports.then_some(*module_identifier)
    })
    .collect()
}

pub(super) fn empty_star_exports(
  compilation: &Compilation,
  empty_modules: &IdentifierSet,
) -> HashSet<DependencyId> {
  let module_graph = compilation.get_module_graph();
  empty_modules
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
            &compilation.module_graph_cache_artifact,
            &compilation.exports_info_artifact,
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
