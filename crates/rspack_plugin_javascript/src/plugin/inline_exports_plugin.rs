use itertools::Itertools;
use rayon::prelude::*;
use rspack_core::{
  Compilation, CompilationOptimizeDependencies, ConnectionState, ExportMode, ExportProvided,
  ExportsInfo, ExportsInfoArtifact, ExportsInfoData, Module, ModuleGraph, ModuleGraphCacheArtifact,
  ModuleGraphConnection, ModuleIdentifier, Plugin, RuntimeSpec, SideEffectsOptimizeArtifact,
  SideEffectsStateArtifact, UsageState, UsedName, UsedNameItem,
  build_module_graph::BuildModuleGraphArtifact, incremental::IncrementalPasses,
};
use rspack_error::{Diagnostic, Result};
use rspack_hook::{plugin, plugin_hook};
use rspack_intern::Atom;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::dependency::ESMImportSpecifierDependency;

fn target_side_effects_connection_state(
  module_id: &ModuleIdentifier,
  module: &dyn Module,
  mg: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  side_effects_state_artifact: &SideEffectsStateArtifact,
) -> ConnectionState {
  if let Some(state) = side_effects_state_artifact.module_evaluation_side_effects_state(module_id) {
    return state;
  }
  module.get_side_effects_connection_state(
    mg,
    module_graph_cache,
    side_effects_state_artifact,
    &mut Default::default(),
    &mut Default::default(),
  )
}

pub fn is_export_inlined(
  exports_info_artifact: &ExportsInfoArtifact,
  module: &ModuleIdentifier,
  ids: &[Atom],
  runtime: Option<&RuntimeSpec>,
) -> bool {
  !ids.is_empty()
    && is_path_inlined(
      exports_info_artifact,
      exports_info_artifact.get_exports_info_data(module),
      ids,
      runtime,
    )
}

fn is_path_inlined(
  exports_info_artifact: &ExportsInfoArtifact,
  exports_info: &ExportsInfoData,
  ids: &[Atom],
  runtime: Option<&RuntimeSpec>,
) -> bool {
  let Some((export_name, suffix)) = ids.split_first() else {
    return false;
  };

  let export_info = exports_info.get_read_only_export_info(export_name);
  // Without nested exports a property suffix cannot change whether the root is inlined.
  if suffix.is_empty() || export_info.exports_info().is_none() {
    return matches!(export_info.used_name(), Some(UsedNameItem::Inlined(_)))
      && export_info.is_used_name_visible(runtime);
  }

  let used_name =
    export_info.get_used_name_for_path(exports_info_artifact, runtime, export_name, suffix);
  matches!(used_name, Some(UsedName::Inlined(_)))
}

pub fn connection_active_inline_value_for_esm_import_specifier(
  dependency: &ESMImportSpecifierDependency,
  connection: &ModuleGraphConnection,
  runtime: Option<&RuntimeSpec>,
  mg: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  side_effects_state_artifact: &SideEffectsStateArtifact,
  exports_info_artifact: &ExportsInfoArtifact,
) -> ConnectionState {
  let dep_meta = mg.get_dep_meta_if_existing(&connection.dependency_id);
  let ids = dep_meta.map_or_else(|| dependency.own_ids(), |meta| meta.ids.as_slice());
  if ids.is_empty() {
    return ConnectionState::Active(true);
  }
  let module_id = connection.module_identifier();
  let module = mg
    .module_by_identifier(module_id)
    .expect("should have target module");
  if !module.build_info().inline_exports {
    return ConnectionState::Active(true);
  }
  if is_export_inlined(exports_info_artifact, module_id, ids, runtime) {
    // Direct imports already have an active ESMImportSideEffectDependency to the target module.
    // Only connections redirected across a skipped side-effect-free barrel need to stay active
    // to preserve target side effects.
    if dep_meta.is_none() {
      return ConnectionState::Active(false);
    }
    return target_side_effects_connection_state(
      module_id,
      module.as_ref(),
      mg,
      module_graph_cache,
      side_effects_state_artifact,
    );
  }
  ConnectionState::Active(true)
}

pub fn connection_active_inline_value_for_esm_export_imported_specifier(
  mode: &ExportMode,
  connection: &ModuleGraphConnection,
  runtime: Option<&RuntimeSpec>,
  mg: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  side_effects_state_artifact: &SideEffectsStateArtifact,
  exports_info_artifact: &ExportsInfoArtifact,
) -> ConnectionState {
  let ExportMode::NormalReexport(mode) = mode else {
    return ConnectionState::Active(true);
  };
  let module_id = connection.module_identifier();
  let module = mg
    .module_by_identifier(module_id)
    .expect("should have target module");
  if !module.build_info().inline_exports {
    return ConnectionState::Active(true);
  }
  let exports_info = exports_info_artifact.get_exports_info_data(module_id);
  if exports_info.other_exports_info().get_used(runtime) != UsageState::Unused {
    return ConnectionState::Active(true);
  }
  for item in &mode.items {
    if item.hidden || item.checked {
      return ConnectionState::Active(true);
    }
    if !is_path_inlined(exports_info_artifact, exports_info, &item.ids, runtime) {
      return ConnectionState::Active(true);
    }
  }
  if mg
    .get_dep_meta_if_existing(&connection.dependency_id)
    .is_none()
  {
    return ConnectionState::Active(false);
  }
  target_side_effects_connection_state(
    module_id,
    module.as_ref(),
    mg,
    module_graph_cache,
    side_effects_state_artifact,
  )
}

#[plugin]
#[derive(Debug, Default)]
pub struct InlineExportsPlugin;

// We put it to optimize_dependencies hook instead of optimize_code_generation hook like MangleExportsPlugin
// because inline can affect side effects optimization (not the SideEffectsFlagPlugin does, the buildChunkGraph
// does), buildChunkGraph can use dependency condition to determine if a dependency still active, if the dependency
// imported export is inlined, then the dependency is inactive and will not be processed by buildChunkGraph, if a
// module's all exports are all being inlined, then the module can be eliminated by buildChunkGraph
#[plugin_hook(CompilationOptimizeDependencies for InlineExportsPlugin, stage = 100)]
async fn optimize_dependencies(
  &self,
  compilation: &Compilation,
  _side_effect_optimize_artifact: &mut SideEffectsOptimizeArtifact,
  build_module_graph_artifact: &mut BuildModuleGraphArtifact,
  exports_info_artifact: &mut ExportsInfoArtifact,
  diagnostics: &mut Vec<Diagnostic>,
) -> Result<Option<bool>> {
  if let Some(diagnostic) = compilation.incremental.disable_passes(
    IncrementalPasses::MODULES_HASHES,
    "InlineExportsPlugin (optimization.inlineExports = true)",
    "it requires calculating the export names of all the modules, which is a global effect",
  ) {
    diagnostics.extend(diagnostic);
  }

  let mg = build_module_graph_artifact.get_module_graph_mut();

  let mut visited: FxHashSet<ExportsInfo> = FxHashSet::default();

  let mut q = mg
    .modules_keys()
    .map(|mid| exports_info_artifact.get_exports_info(mid))
    .collect_vec();

  while !q.is_empty() {
    let items = std::mem::take(&mut q);
    let batch = items
      .par_iter()
      .filter_map(|exports_info| {
        let exports_info_data = exports_info.as_data(exports_info_artifact);
        // If there are other usage (e.g. `import { Kind } from './enum'; Kind;`) in any runtime,
        // then we cannot inline this export.
        if exports_info_data.other_exports_info().get_used(None) != UsageState::Unused {
          return None;
        }

        let exports = exports_info_data.exports();
        let mut export_list = None;
        // Inlining and nested export discovery are independent of name order.
        for export_info_data in exports.values_unordered() {
          let do_inline = !export_info_data.has_used_name()
            && export_info_data.can_inline() == Some(true)
            && matches!(export_info_data.provided(), Some(ExportProvided::Provided));

          let nested_exports_info = if export_info_data.exports_info_owned() {
            let used = export_info_data.get_used(None);
            if used == UsageState::OnlyPropertiesUsed || used == UsageState::Unused {
              export_info_data.exports_info()
            } else {
              None
            }
          } else {
            None
          };
          if do_inline || nested_exports_info.is_some() {
            // Most lists stay empty. Reserve once on the first match to avoid
            // reallocations when many exports need work.
            export_list
              .get_or_insert_with(|| Vec::with_capacity(exports.len()))
              .push((export_info_data.id(), nested_exports_info, do_inline));
          }
        }

        export_list.map(|list| (*exports_info, list))
      })
      .collect::<FxHashMap<_, _>>();

    visited.extend(batch.keys());
    for (_, export_list) in batch {
      q.extend(
        export_list
          .into_iter()
          .filter_map(|(export_info, nested_exports_info, do_inline)| {
            if do_inline {
              let data = export_info.as_data_mut(exports_info_artifact);
              data.set_used_name(UsedNameItem::Inlined(
                data
                  .can_inline_provide()
                  .expect("should have provided inline value")
                  .clone(),
              ));
            }
            nested_exports_info
          })
          .filter(|e| !visited.contains(e)),
      );
    }
  }

  Ok(None)
}

impl Plugin for InlineExportsPlugin {
  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx
      .compilation_hooks
      .optimize_dependencies
      .tap(optimize_dependencies::new(self));
    Ok(())
  }
}
