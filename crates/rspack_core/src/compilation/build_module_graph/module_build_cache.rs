use std::sync::Arc;

use rspack_collections::{Identifiable, IdentifierDashMap};
use rspack_error::{Result, ToStringResultToRspackResultExt};

use crate::{
  BoxModule, BuildContext, BuildModuleGraphArtifact, FileSystemInfo, ModuleBuildResult,
  ModuleIdentifier, NeedBuildContext,
  new_cache::{CacheFacade, CacheValue},
};

/// Cache for completed module build results, validated by each module's `need_build` implementation.
///
/// Memory entries share the build result with the graph. Persistent entries
/// encode the build result directly, including its dependencies and build metadata.
#[derive(Debug, Clone)]
pub(crate) struct ModuleBuildCache {
  cache: CacheFacade,
  restore_enabled: bool,
  pending: Arc<IdentifierDashMap<u64>>,
}

impl ModuleBuildCache {
  pub(crate) fn new(cache: CacheFacade, restore_enabled: bool) -> Self {
    Self {
      cache,
      restore_enabled,
      pending: Default::default(),
    }
  }

  /// Defers publishing a built module until the build-module-graph phase has
  /// completed, so make-stage mutations are included in the cache entry.
  pub(crate) fn mark_pending(&self, module_identifier: ModuleIdentifier, build_start_time: u64) {
    self.pending.insert(module_identifier, build_start_time);
  }

  pub(crate) async fn restore(
    &self,
    module: &mut BoxModule,
    build_context: &BuildContext,
    force_build: bool,
  ) -> Result<bool> {
    if !self.restore_enabled {
      return Ok(false);
    }

    let identifier = module.identifier();
    let Some(result) = self
      .cache
      .get::<ModuleBuildResult>(identifier.as_str(), None)
    else {
      return Ok(false);
    };
    if module
      .need_build(&NeedBuildContext::new(
        result.as_arc(),
        &build_context.file_system_info,
        &build_context.value_cache_versions,
        &build_context.compiler_options,
        force_build,
      ))
      .await?
    {
      return Ok(false);
    }
    let Some(state) = module.build_result_state_mut() else {
      return Ok(false);
    };
    state.set_built(result.into_arc());

    self.cache.record_reuse();
    Ok(true)
  }

  /// Stores module build results built during this phase from the final module graph.
  ///
  /// Cache preparation is parallel. Modules, dependencies and blocks retain
  /// shared identity.
  pub(crate) async fn store_pending(
    &self,
    artifact: &BuildModuleGraphArtifact,
    file_system_info: &FileSystemInfo,
  ) -> Result<()> {
    let pending = self
      .pending
      .iter()
      .map(|entry| (*entry.key(), *entry.value()))
      .collect::<Vec<_>>();
    self.pending.clear();

    let module_graph = artifact.get_module_graph();
    let prepared_modules = rspack_parallel::scope::<_, Result<_>>(|token| {
      for (module_identifier, build_start_time) in pending {
        // SAFETY: the scope is awaited before the module graph is mutated.
        let task = unsafe { token.used((module_graph, file_system_info)) };
        task.spawn(move |(module_graph, file_system_info)| async move {
          let Some(module) = module_graph.module_by_identifier(&module_identifier) else {
            return Ok(None);
          };
          module
            .prepare_for_cache(file_system_info, build_start_time)
            .await?;
          Ok(Some(module_identifier))
        });
      }
    })
    .await
    .into_iter()
    .map(|result| result.to_rspack_result().and_then(|result| result))
    .collect::<Result<Vec<_>>>()?;

    let cache_entries = prepared_modules
      .into_iter()
      .flatten()
      .filter_map(|module_identifier| {
        let module = module_graph.module_by_identifier(&module_identifier)?;
        let build_result = module.build_result();
        build_result.freeze_build_info();
        build_result.freeze_build_meta();
        Some((module_identifier, Arc::clone(build_result)))
      })
      .collect::<Vec<_>>();

    for (module_identifier, entry) in cache_entries {
      self
        .cache
        .store(module_identifier.as_str(), None, CacheValue::from(entry));
    }
    Ok(())
  }
}
