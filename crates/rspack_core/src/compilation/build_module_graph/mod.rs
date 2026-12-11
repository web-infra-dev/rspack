mod graph_updater;
mod lazy_barrel_artifact;
pub(crate) mod module_build_cache;
mod module_executor;
pub mod pass;

use std::sync::atomic::Ordering;

use rspack_error::Result;
use rspack_util::tracing_preset::TRACING_BENCH_TARGET;
use tracing::instrument;

pub use self::{
  graph_updater::{
    ModuleGraphUpdateResult, UpdateParam, expand_module_executor_results, update_module_graph,
  },
  lazy_barrel_artifact::{
    ForwardId, ForwardedIdSet, HasLazyDependencies, LazyDependencies, LazyUntil, ModuleToLazyMake,
  },
  module_executor::{
    ExecuteModuleId, ExecuteModuleResult, ExecutedRuntimeModule, ModuleExecutor,
    ModuleExecutorHandle,
  },
};
pub use crate::BuildModuleGraphArtifact;
use crate::{Compilation, ExportsInfoArtifact};

pub async fn build_module_graph_pass(compilation: &mut Compilation) -> Result<()> {
  do_build_module_graph(compilation).await?;
  Ok(())
}

#[instrument("Compilation:build_module_graph",target=TRACING_BENCH_TARGET, skip_all)]
pub async fn do_build_module_graph(compilation: &mut Compilation) -> Result<()> {
  // run module_executor
  if let Some(module_executor) = &mut compilation.module_executor {
    let mut module_executor = std::mem::take(module_executor);
    let result = module_executor.before_build_module_graph(compilation).await;
    compilation.module_executor = Some(module_executor);
    result?;
  }

  let artifact = compilation.build_module_graph_artifact.steal();
  let exports_info_artifact = compilation.exports_info_artifact.steal();
  let update = build_module_graph(compilation, artifact, exports_info_artifact).await;
  compilation.apply_module_graph_update(update)?;

  compilation.in_finish_make.store(true, Ordering::Release);

  Ok(())
}

/// make module graph, support incremental rebuild
///
/// The main method for updating the module graph in the make phase,
/// it will use entries, modified_files, removed_files to update the module graph.
pub async fn build_module_graph(
  compilation: &Compilation,
  mut artifact: BuildModuleGraphArtifact,
  exports_info_artifact: ExportsInfoArtifact,
) -> ModuleGraphUpdateResult {
  let mut params = Vec::with_capacity(6);

  if !compilation.entries.is_empty() {
    params.push(UpdateParam::BuildEntry(
      compilation
        .entries
        .values()
        .flat_map(|item| item.all_dependencies())
        .chain(compilation.global_entry.all_dependencies())
        .copied()
        .collect(),
    ));
  }
  // A legacy persistent cache restores entire modules, including their old parsers.
  // The module build cache instead validates its etag against a fresh factory instance.
  if !compilation.is_rebuild
    && matches!(
      compilation.options.cache,
      crate::CacheOptions::Persistent(_)
    )
    && !compilation.options.experiments.new_cache.is_enabled()
  {
    let stale = modules_with_changed_parser(compilation, &artifact).await;
    if !stale.is_empty() {
      params.push(UpdateParam::ForceBuildModules(stale));
    }
  }
  params.push(UpdateParam::CheckNeedBuild);
  if !compilation.modified_files.is_empty() {
    params.push(UpdateParam::ModifiedFiles(
      compilation.modified_files.clone(),
    ));
  }
  if !compilation.removed_files.is_empty() {
    params.push(UpdateParam::RemovedFiles(compilation.removed_files.clone()));
  }

  // reset temporary data
  artifact.reset_temporary_data();
  update_module_graph(compilation, artifact, exports_info_artifact, params).await
}

async fn modules_with_changed_parser(
  compilation: &Compilation,
  artifact: &BuildModuleGraphArtifact,
) -> rspack_collections::IdentifierSet {
  use crate::{Module, NormalModule};

  let mut stale = rspack_collections::IdentifierSet::default();
  let mut current = rustc_hash::FxHashMap::default();
  for (id, module) in artifact.get_module_graph().modules() {
    let Some(normal) = module.downcast_ref::<NormalModule>() else {
      continue;
    };
    let module_type = *normal.module_type();
    if !module_type.is_js_auto() && !module_type.is_js_esm() {
      continue;
    }
    let cached = normal.parser_and_generator().build_cache_etag();
    let key = (module_type, normal.rule_effect_indices());
    let etag = match current.entry(key) {
      std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
      std::collections::hash_map::Entry::Vacant(entry) => {
        let options = compilation
          .options
          .module
          .get_rule_options(key.1, module_type);
        let parser = compilation
          .plugin_driver
          .create_parser_and_generator(
            module_type,
            options.parser.as_deref(),
            options.generator.as_deref(),
          )
          .await;
        entry.insert(parser.ok().map(|p| p.build_cache_etag()))
      }
    };
    if etag.as_ref() != Some(&cached) {
      stale.insert(*id);
    }
  }
  stale
}

/// Clean up module graph when finish make.
///
/// Theoretically, we can extract the make stage into a pure function, but some hooks
/// such as `compiler.hooks.finish_make` require a complete compilation structure,
/// so the current approach is to split the make stage into `make` and `finish_make`.
///
/// TODO after hooks support using artifact as a parameter, consider merging make and finish_make.
pub async fn finish_build_module_graph(
  compilation: &Compilation,
  artifact: BuildModuleGraphArtifact,
  exports_info_artifact: ExportsInfoArtifact,
) -> ModuleGraphUpdateResult {
  update_module_graph(
    compilation,
    artifact,
    exports_info_artifact,
    vec![UpdateParam::BuildEntryAndClean(
      compilation
        .entries
        .values()
        .flat_map(|item| item.all_dependencies())
        .chain(compilation.global_entry.all_dependencies())
        .copied()
        .collect(),
    )],
  )
  .await
}
