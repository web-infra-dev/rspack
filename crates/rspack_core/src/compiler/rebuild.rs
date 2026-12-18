use std::sync::Arc;

use rspack_collections::IdentifierMap;
use rspack_error::Result;
use rspack_hash::RspackHashDigest;
use rspack_paths::{InternedPath, InternedPathSet};
use rspack_tasks::within_compiler_context;
use rustc_hash::FxHashSet;

use crate::{
  ChunkGraph, ChunkKind, Compilation, Compiler, RuntimeModuleRecord, RuntimeSpec,
  chunk_graph_chunk::ChunkIdMap,
  chunk_graph_module::{ModuleIdMap, ModuleIdSet},
  compilation::build_module_graph::ModuleExecutor,
  incremental::{Incremental, IncrementalPasses},
};

impl Compiler {
  pub async fn rebuild(
    &mut self,
    changed_files: FxHashSet<String>,
    deleted_files: FxHashSet<String>,
  ) -> Result<()> {
    let result = within_compiler_context(
      self.compiler_context.clone(),
      self.rebuild_inner(changed_files, deleted_files),
    )
    .await;
    self.store_cache_metadata(result.is_ok());
    match result {
      Ok(_) => {
        self
          .plugin_driver
          .compiler_hooks
          .done
          .call(&self.compilation)
          .await
      }
      Err(e) => {
        let failed = self
          .plugin_driver
          .compiler_hooks
          .failed
          .call(&self.compilation, &e)
          .await;
        failed.and(Err(e))
      }
    }
  }

  #[tracing::instrument("Compiler:rebuild", skip_all, fields(
    compiler.changed_files = ?changed_files.iter().cloned().collect::<Vec<_>>(),
    compiler.deleted_files = ?deleted_files.iter().cloned().collect::<Vec<_>>()
  ))]
  async fn rebuild_inner(
    &mut self,
    changed_files: FxHashSet<String>,
    deleted_files: FxHashSet<String>,
  ) -> Result<()> {
    let records = self.last_records.clone();

    // build without stats
    {
      let mut modified_files: InternedPathSet = InternedPathSet::default();
      modified_files.extend(changed_files.iter().map(InternedPath::from));
      let mut removed_files: InternedPathSet = InternedPathSet::default();
      removed_files.extend(deleted_files.iter().map(InternedPath::from));

      let mut all_files = modified_files.clone();
      all_files.extend(removed_files.iter().cloned());

      self.resolver_factory.clear_cache();
      self.loader_resolver_factory.clear_cache();
      self.plugin_driver.clear_cache(self.compilation.id());

      let compilation_logging = self.compilation.get_logging().clone();
      compilation_logging.clear();
      let runtime_names = self.compilation.runtime_names.clone();

      let mut next_compilation = Compilation::new(
        self.id,
        self.options.clone(),
        self.platform.clone(),
        self.plugin_driver.clone(),
        self.buildtime_plugin_driver.clone(),
        self.resolver_factory.clone(),
        self.loader_resolver_factory.clone(),
        records,
        if !self
          .options
          .incremental
          .passes
          .contains(IncrementalPasses::BUILD_MODULE_GRAPH)
          || self.compilation.exports_info_artifact.has_checkpoint()
        {
          Incremental::new_hot(self.options.incremental)
        } else {
          // Module graph recovery needs the checkpoint created after finishModules.
          // A fatal make/finishMake error can stop before it, unlike module diagnostics.
          self.incremental_artifacts.reset();
          Incremental::new_cold(self.options.incremental)
        },
        Some(ModuleExecutor::default()),
        compilation_logging,
        self.cache.clone(),
        self
          .loader_cache
          .load()
          .as_ref()
          .map_or_default(Arc::downgrade),
        modified_files,
        removed_files,
        self.input_filesystem.clone(),
        self.intermediate_filesystem.clone(),
        self.output_filesystem.clone(),
        true,
        self.compiler_context.clone(),
        runtime_names,
      );
      next_compilation.hot_index = self.compilation.hot_index;

      // Cycle errors have incomplete dependencies, so keep the fresh executor
      // when the previous compilation encountered a cycle.
      if next_compilation
        .incremental
        .mutations_readable(IncrementalPasses::BUILD_MODULE_GRAPH)
        && self
          .compilation
          .module_executor
          .as_ref()
          .is_some_and(|executor| !executor.has_build_cycle)
      {
        next_compilation.module_executor = std::mem::take(&mut self.compilation.module_executor);
      }

      // Artifact recovery belongs to incremental compilation and is independent
      // from the configured build cache.
      let old_compilation = std::mem::replace(&mut self.compilation, next_compilation);
      self
        .incremental_artifacts
        .store_previous_compilation(Box::new(old_compilation));

      // FOR BINDING SAFETY:
      // Update `compilation` for each rebuild.
      // Make sure `thisCompilation` hook was called before any other hooks that leverage `JsCompilation`.
      self.compile().await?;
    }

    self
      .plugin_driver
      .compiler_hooks
      .after_compile
      .call(&mut self.compilation)
      .await?;
    self.compile_done().await?;

    #[cfg(allocative)]
    crate::utils::snapshot_allocative("rebuild", self)?;

    Ok(())
  }
}

#[derive(Debug)]
pub struct CompilationRecords {
  pub runtimes: RuntimeSpec,
  pub runtime_modules: IdentifierMap<RuntimeModuleRecord>,
  pub chunks: ChunkIdMap<(RuntimeSpec, ModuleIdSet)>,
  pub modules: ModuleIdMap<ChunkIdMap<RspackHashDigest>>,
  pub hash: Option<RspackHashDigest>,
}

impl CompilationRecords {
  pub fn record(compilation: &Compilation) -> Self {
    Self {
      runtimes: Self::record_runtimes(compilation),
      runtime_modules: Self::record_runtime_modules(compilation),
      chunks: Self::record_chunks(compilation),
      modules: Self::record_modules(compilation),
      hash: Self::record_hash(compilation),
    }
  }

  fn record_hash(compilation: &Compilation) -> Option<RspackHashDigest> {
    compilation.hash.clone()
  }

  fn record_modules(compilation: &Compilation) -> ModuleIdMap<ChunkIdMap<RspackHashDigest>> {
    let mut modules = ModuleIdMap::with_capacity_and_hasher(
      compilation.module_ids_artifact.len(),
      Default::default(),
    );
    for (identifier, module) in &compilation
      .build_chunk_graph_artifact
      .chunk_graph
      .chunk_graph_module_by_module_identifier
    {
      let Some(module_id) =
        ChunkGraph::get_module_id(&compilation.module_ids_artifact, *identifier)
      else {
        continue;
      };
      let mut hashes = ChunkIdMap::default();
      for chunk in &module.chunks {
        let chunk = compilation
          .build_chunk_graph_artifact
          .chunk_by_ukey
          .expect_get(chunk);
        let chunk_id = chunk.id().expect("should have chunk_id").clone();
        let hash = compilation
          .code_generation_results
          .get_hash(identifier, Some(chunk.runtime()))
          .expect("should have hash");
        hashes.insert(chunk_id, hash.clone());
      }
      modules.insert(module_id.clone(), hashes);
    }
    modules
  }

  fn record_runtime_modules(compilation: &Compilation) -> IdentifierMap<RuntimeModuleRecord> {
    compilation
      .runtime_modules
      .iter()
      .map(|(identifier, module)| {
        (
          *identifier,
          RuntimeModuleRecord {
            hash: compilation
              .runtime_modules_hash
              .get(identifier)
              .expect("should have runtime module hash")
              .clone(),
            update_data: module.get_update_data(compilation),
            // Retain loading metadata, but custom sources still need a full update.
            has_custom_source: module.get_custom_source().is_some(),
          },
        )
      })
      .collect()
  }

  fn record_runtimes(compilation: &Compilation) -> RuntimeSpec {
    let mut runtimes = RuntimeSpec::default();
    for entry_ukey in compilation.get_chunk_graph_entries() {
      if let Some(entry_chunk) = compilation
        .build_chunk_graph_artifact
        .chunk_by_ukey
        .get(&entry_ukey)
      {
        runtimes.extend(entry_chunk.runtime());
      }
    }
    runtimes
  }

  fn record_chunks(compilation: &Compilation) -> ChunkIdMap<(RuntimeSpec, ModuleIdSet)> {
    compilation
      .build_chunk_graph_artifact
      .chunk_by_ukey
      .values()
      .filter(|chunk| chunk.kind() != ChunkKind::HotUpdate)
      .map(|chunk| {
        let chunk_id = chunk.expect_id().clone();
        let chunk_runtime = chunk.runtime().clone();
        let modules = compilation
          .build_chunk_graph_artifact
          .chunk_graph
          .get_chunk_modules_identifier(&chunk.ukey());
        let mut chunk_modules =
          ModuleIdSet::with_capacity_and_hasher(modules.len(), Default::default());
        chunk_modules.extend(modules.iter().filter_map(|m| {
          ChunkGraph::get_module_id(&compilation.module_ids_artifact, *m).cloned()
        }));
        (chunk_id, (chunk_runtime, chunk_modules))
      })
      .collect()
  }
}
