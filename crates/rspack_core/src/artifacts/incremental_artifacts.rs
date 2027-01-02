use crate::{
  BuildChunkGraphArtifact, ChunkRenderCacheArtifact, Compilation,
  ProcessRuntimeRequirementsCacheArtifact, artifacts::ArtifactExt, fast_drop,
  incremental::IncrementalPasses, recover_artifact,
};

/// Owns the previous compilation artifacts used by incremental passes.
///
/// Artifact recovery is part of incremental compilation itself. It must stay
/// available even when caching is disabled.
#[derive(Debug, Default)]
pub(crate) struct IncrementalArtifacts {
  previous_compilation: Option<Box<Compilation>>,
  pending_caches: Option<Box<PendingCaches>>,

  // The build chunk graph artifact is mutated by later passes, so recover it
  // from a snapshot captured immediately after its own pass instead of from
  // the final previous compilation.
  build_chunk_graph_artifact_snapshot: BuildChunkGraphArtifact,
}

impl IncrementalArtifacts {
  pub(crate) fn reset(&mut self) {
    *self = Self::default();
  }

  pub(crate) fn store_previous_compilation(&mut self, compilation: Box<Compilation>) {
    self.previous_compilation = Some(compilation);
  }

  /// Release a full rebuild's previous compilation after `thisCompilation`.
  pub(crate) fn free_previous_compilation(&mut self) {
    let Some(mut previous) = self.previous_compilation.take() else {
      return;
    };

    // Recover only when each pass starts. If make fails, the next rebuild
    // must see the failed compilation's fresh caches, not an older generation.
    let caches = self.pending_caches.get_or_insert_default();
    caches.runtime_requirements =
      Some(previous.process_runtime_requirements_cache_artifact.steal());
    caches.chunk_render = Some(previous.chunk_render_cache_artifact.steal());
    fast_drop(previous);
  }

  /// Frees the previous compilation's assets. Recovery never reads them.
  ///
  /// JS getters copy an asset out of the compilation the compiler holds. A copy
  /// that started before the rebuild swapped compilations still points into the
  /// previous compilation's assets, so call this only after the new compilation's
  /// `thisCompilation` hook has run on the JS thread.
  pub(crate) fn free_previous_assets(&mut self) {
    if let Some(compilation) = &mut self.previous_compilation {
      *compilation.assets_mut() = Default::default();
    }
  }

  pub(crate) fn recover(&mut self, passes: IncrementalPasses, compilation: &mut Compilation) {
    if passes.contains(IncrementalPasses::BUILD_CHUNK_GRAPH)
      && BuildChunkGraphArtifact::should_recover(&compilation.incremental)
    {
      BuildChunkGraphArtifact::recover(
        &compilation.incremental,
        &mut compilation.build_chunk_graph_artifact,
        &mut self.build_chunk_graph_artifact_snapshot,
      );
    }

    let Some(previous) = self.previous_compilation.as_mut() else {
      if let Some(caches) = &mut self.pending_caches {
        caches.recover(passes, compilation);
      }
      return;
    };
    let incremental = &compilation.incremental;

    if passes.contains(IncrementalPasses::BUILD_MODULE_GRAPH) {
      recover_artifact(
        incremental,
        &mut compilation.build_module_graph_artifact,
        &mut previous.build_module_graph_artifact,
      );
      recover_artifact(
        incremental,
        &mut compilation.exports_info_artifact,
        &mut previous.exports_info_artifact,
      );
    }

    if passes.contains(IncrementalPasses::FINISH_MODULES) {
      recover_artifact(
        incremental,
        &mut compilation.async_modules_artifact,
        &mut previous.async_modules_artifact,
      );
      recover_artifact(
        incremental,
        &mut compilation.dependencies_diagnostics_artifact,
        &mut previous.dependencies_diagnostics_artifact,
      );
    }

    if passes.contains(IncrementalPasses::OPTIMIZE_DEPENDENCIES) {
      recover_artifact(
        incremental,
        &mut compilation.side_effects_optimize_artifact,
        &mut previous.side_effects_optimize_artifact,
      );
    }

    if passes.contains(IncrementalPasses::OPTIMIZE_CHUNK_MODULES) {
      recover_artifact(
        incremental,
        &mut compilation.imported_by_defer_modules_artifact,
        &mut previous.imported_by_defer_modules_artifact,
      );
    }

    if passes.contains(IncrementalPasses::MODULE_IDS) {
      recover_artifact(
        incremental,
        &mut compilation.module_ids_artifact,
        &mut previous.module_ids_artifact,
      );
    }

    if passes.contains(IncrementalPasses::CHUNK_IDS) {
      recover_artifact(
        incremental,
        &mut compilation.named_chunk_ids_artifact,
        &mut previous.named_chunk_ids_artifact,
      );
    }

    if passes.contains(IncrementalPasses::MODULES_HASHES) {
      recover_artifact(
        incremental,
        &mut compilation.cgm_hash_artifact,
        &mut previous.cgm_hash_artifact,
      );
    }

    if passes.contains(IncrementalPasses::MODULES_CODEGEN) {
      recover_artifact(
        incremental,
        &mut compilation.code_generation_results,
        &mut previous.code_generation_results,
      );
    }

    if passes.contains(IncrementalPasses::MODULES_RUNTIME_REQUIREMENTS) {
      recover_artifact(
        incremental,
        &mut compilation.cgm_runtime_requirements_artifact,
        &mut previous.cgm_runtime_requirements_artifact,
      );
      recover_artifact(
        incremental,
        &mut compilation.process_runtime_requirements_cache_artifact,
        &mut previous.process_runtime_requirements_cache_artifact,
      );
    }

    if passes.contains(IncrementalPasses::CHUNKS_RUNTIME_REQUIREMENTS) {
      recover_artifact(
        incremental,
        &mut compilation.cgc_runtime_requirements_artifact,
        &mut previous.cgc_runtime_requirements_artifact,
      );
      recover_artifact(
        incremental,
        &mut compilation.runtime_proxy_metadata_artifact,
        &mut previous.runtime_proxy_metadata_artifact,
      );
    }

    if passes.contains(IncrementalPasses::CHUNKS_HASHES) {
      recover_artifact(
        incremental,
        &mut compilation.chunk_hashes_artifact,
        &mut previous.chunk_hashes_artifact,
      );
    }

    if passes.contains(IncrementalPasses::CHUNK_ASSET) {
      recover_artifact(
        incremental,
        &mut compilation.chunk_render_artifact,
        &mut previous.chunk_render_artifact,
      );
      recover_artifact(
        incremental,
        &mut compilation.chunk_render_cache_artifact,
        &mut previous.chunk_render_cache_artifact,
      );
    }
  }

  pub(crate) fn capture(&mut self, passes: IncrementalPasses, compilation: &mut Compilation) {
    if passes.contains(IncrementalPasses::BUILD_CHUNK_GRAPH)
      && BuildChunkGraphArtifact::should_recover(&compilation.incremental)
    {
      BuildChunkGraphArtifact::recover(
        &compilation.incremental,
        &mut self.build_chunk_graph_artifact_snapshot,
        &mut compilation.build_chunk_graph_artifact,
      );
    }
  }
}

/// Full rebuilds release the previous compilation before these passes run.
#[derive(Debug, Default)]
struct PendingCaches {
  runtime_requirements: Option<ProcessRuntimeRequirementsCacheArtifact>,
  chunk_render: Option<ChunkRenderCacheArtifact>,
}

impl PendingCaches {
  fn recover(&mut self, passes: IncrementalPasses, compilation: &mut Compilation) {
    if passes.contains(ProcessRuntimeRequirementsCacheArtifact::PASS)
      && let Some(mut cache) = self.runtime_requirements.take()
    {
      ProcessRuntimeRequirementsCacheArtifact::recover(
        &compilation.incremental,
        &mut compilation.process_runtime_requirements_cache_artifact,
        &mut cache,
      );
    }
    if passes.contains(ChunkRenderCacheArtifact::PASS)
      && let Some(mut cache) = self.chunk_render.take()
    {
      ChunkRenderCacheArtifact::recover(
        &compilation.incremental,
        &mut compilation.chunk_render_cache_artifact,
        &mut cache,
      );
    }
  }
}
