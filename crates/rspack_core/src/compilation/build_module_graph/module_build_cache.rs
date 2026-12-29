use std::sync::Arc;

use rspack_collections::IdentifierDashMap;
use rspack_error::{Result, ToStringResultToRspackResultExt};

use crate::{
  BoxModule, BuildCachePolicy, BuildContext, BuildModuleGraphArtifact, CompilerOptions,
  FileSystemInfo, ModuleBuildResult, ModuleIdentifier, NeedBuildContext,
  cache::{CacheFacade, CacheValue},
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
    let BuildCachePolicy::Enabled(etag) =
      module.build_cache_policy(&build_context.compiler_options)
    else {
      return Ok(false);
    };
    let Some(result) = self
      .cache
      .get::<ModuleBuildResult>(identifier.as_str(), etag)
    else {
      return Ok(false);
    };
    if module
      .need_build(&NeedBuildContext::new(
        result.as_arc(),
        &build_context.file_system_info,
        &build_context.value_cache_versions,
        &build_context.compiler_options,
        build_context.hot,
        force_build,
      ))
      .await?
    {
      return Ok(false);
    }
    module.restore_build_result(result.into_arc());

    self.cache.record_reuse();
    Ok(true)
  }

  /// Publishes pending build results after all modules finish cache preparation.
  pub(crate) async fn store_pending(
    &self,
    artifact: &BuildModuleGraphArtifact,
    file_system_info: &FileSystemInfo,
    compiler_options: &CompilerOptions,
  ) -> Result<()> {
    let mut pending = Vec::with_capacity(self.pending.len());
    pending.extend(
      self
        .pending
        .iter()
        .map(|entry| (*entry.key(), *entry.value())),
    );
    self.pending.clear();

    let module_graph = artifact.get_module_graph();
    let prepared_modules = rspack_parallel::scope::<_, Result<_>>(|token| {
      for (module_identifier, build_start_time) in pending {
        // SAFETY: the scope is awaited before the module graph is mutated.
        let task = unsafe { token.used((module_graph, file_system_info, compiler_options)) };
        task.spawn(
          move |(module_graph, file_system_info, compiler_options)| async move {
            let Some(module) = module_graph.module_by_identifier(&module_identifier) else {
              return Ok(None);
            };
            let BuildCachePolicy::Enabled(etag) = module.build_cache_policy(compiler_options)
            else {
              return Ok(None);
            };
            module
              .prepare_build_cache(file_system_info, build_start_time)
              .await?;
            let Some(build_result) = module.build_result().built() else {
              return Ok(None);
            };
            Ok(Some((module_identifier, etag, Arc::clone(build_result))))
          },
        );
      }
    })
    .await
    .into_iter()
    .map(|result| result.to_rspack_result().and_then(|result| result))
    .collect::<Result<Vec<_>>>()?;

    for (module_identifier, etag, build_result) in prepared_modules.into_iter().flatten() {
      build_result.freeze_build_assets();
      self.cache.store(
        module_identifier.as_str(),
        etag,
        CacheValue::from(build_result),
      );
    }
    Ok(())
  }
}
