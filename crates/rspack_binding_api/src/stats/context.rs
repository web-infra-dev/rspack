use std::sync::atomic::{AtomicU8, Ordering};

use rspack_core::{
  BuildChunkGraphArtifact, BuildModuleGraphArtifact, ChunkHashesArtifact, Compilation,
  ExportsInfoArtifact, ModuleGraph, ModuleGraphCacheArtifact, ModuleIdsArtifact, StealCell,
};

const STATS_ARTIFACT_FALLBACK_EXPORTS_INFO: u8 = 1 << 0;
const STATS_ARTIFACT_FALLBACK_MODULE_GRAPH_CACHE: u8 = 1 << 1;
const STATS_ARTIFACT_FALLBACK_BUILD_MODULE_GRAPH: u8 = 1 << 2;
const STATS_ARTIFACT_FALLBACK_MODULE_IDS: u8 = 1 << 3;
const STATS_ARTIFACT_FALLBACK_CHUNK_HASHES: u8 = 1 << 4;

/// All state (including missing-artifact warnings) belongs to one toJson call.
/// Only compilation data is borrowed by the result.
pub(super) struct Stats<'a> {
  pub(super) compilation: &'a Compilation,
  artifact_fallback_flags: AtomicU8,
}

impl<'a> Stats<'a> {
  pub(super) fn new(compilation: &'a Compilation) -> Self {
    Self {
      compilation,
      artifact_fallback_flags: AtomicU8::new(0),
    }
  }

  fn read<T>(&self, cell: &'a StealCell<T>, flag: u8) -> Option<&'a T> {
    cell.try_read().or_else(|| {
      self
        .artifact_fallback_flags
        .fetch_or(flag, Ordering::Relaxed);
      None
    })
  }

  pub(super) fn artifact_fallback_flags(&self) -> u8 {
    self.artifact_fallback_flags.load(Ordering::Relaxed)
  }

  pub(super) fn artifact_fallback_names(flags: u8) -> Vec<&'static str> {
    let mut names = Vec::new();
    if flags & STATS_ARTIFACT_FALLBACK_EXPORTS_INFO != 0 {
      names.push("exportsInfo");
    }
    if flags & STATS_ARTIFACT_FALLBACK_MODULE_GRAPH_CACHE != 0 {
      names.push("moduleGraph");
    }
    if flags & STATS_ARTIFACT_FALLBACK_BUILD_MODULE_GRAPH != 0 {
      names.push("buildModuleGraph");
    }
    if flags & STATS_ARTIFACT_FALLBACK_MODULE_IDS != 0 {
      names.push("moduleIds");
    }
    if flags & STATS_ARTIFACT_FALLBACK_CHUNK_HASHES != 0 {
      names.push("chunkHashes");
    }
    names
  }

  pub(super) fn chunks(&self) -> &'a BuildChunkGraphArtifact {
    &self.compilation.build_chunk_graph_artifact
  }

  pub(super) fn module_graph(&self) -> Option<&'a ModuleGraph> {
    self
      .try_build_module_graph_artifact()
      .map(BuildModuleGraphArtifact::get_module_graph)
  }

  pub(super) fn module_executor_module_graph(&self) -> Option<&'a ModuleGraph> {
    self
      .module_executor_make_artifact()
      .map(BuildModuleGraphArtifact::get_module_graph)
  }

  pub(super) fn try_exports_info_artifact(&self) -> Option<&'a ExportsInfoArtifact> {
    self.read(
      &self.compilation.exports_info_artifact,
      STATS_ARTIFACT_FALLBACK_EXPORTS_INFO,
    )
  }

  pub(super) fn try_module_graph_cache_artifact(&self) -> Option<&'a ModuleGraphCacheArtifact> {
    self.read(
      &self.compilation.module_graph_cache_artifact,
      STATS_ARTIFACT_FALLBACK_MODULE_GRAPH_CACHE,
    )
  }

  pub(super) fn try_build_module_graph_artifact(&self) -> Option<&'a BuildModuleGraphArtifact> {
    self.read(
      &self.compilation.build_module_graph_artifact,
      STATS_ARTIFACT_FALLBACK_BUILD_MODULE_GRAPH,
    )
  }

  pub(super) fn try_module_ids_artifact(&self) -> Option<&'a ModuleIdsArtifact> {
    self.read(
      &self.compilation.module_ids_artifact,
      STATS_ARTIFACT_FALLBACK_MODULE_IDS,
    )
  }

  pub(super) fn try_chunk_hashes_artifact(&self) -> Option<&'a ChunkHashesArtifact> {
    self.read(
      &self.compilation.chunk_hashes_artifact,
      STATS_ARTIFACT_FALLBACK_CHUNK_HASHES,
    )
  }

  pub(super) fn module_executor_make_artifact(&self) -> Option<&'a BuildModuleGraphArtifact> {
    self.read(
      &self.compilation.module_executor.as_ref()?.make_artifact,
      STATS_ARTIFACT_FALLBACK_BUILD_MODULE_GRAPH,
    )
  }

  pub(super) fn module_executor_exports_info_artifact(&self) -> Option<&'a ExportsInfoArtifact> {
    self.read(
      &self
        .compilation
        .module_executor
        .as_ref()?
        .exports_info_artifact,
      STATS_ARTIFACT_FALLBACK_EXPORTS_INFO,
    )
  }
}
