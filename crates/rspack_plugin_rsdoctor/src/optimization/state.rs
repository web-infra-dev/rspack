use std::mem::swap;

use rspack_core::{
  AsyncModulesArtifact, BuildChunkGraphArtifact, BuildModuleGraphArtifact, Compilation,
  ExportsInfoArtifact, ModuleGraphCacheArtifact, ModuleIdsArtifact, SideEffectsOptimizeArtifact,
  StealCell,
};
use rspack_error::Diagnostic;

use super::split;

/// The opt-in snapshot is taken once before chunk optimization. Its graph and
/// exports still contain the checkpoint from before dependency optimization.
pub(super) struct Graph {
  modules: StealCell<BuildModuleGraphArtifact>,
  exports: StealCell<ExportsInfoArtifact>,
  redirects: StealCell<SideEffectsOptimizeArtifact>,
  async_modules: StealCell<AsyncModulesArtifact>,
  cache: StealCell<ModuleGraphCacheArtifact>,
  ids: StealCell<ModuleIdsArtifact>,
  chunks: BuildChunkGraphArtifact,
  diagnostics: Vec<Diagnostic>,
}

impl Graph {
  pub fn capture(c: &Compilation) -> Self {
    let mut modules = BuildModuleGraphArtifact::new();
    modules.module_graph = c.get_module_graph().snapshot();
    modules.entry_dependencies = c.build_module_graph_artifact.entry_dependencies.clone();
    modules.side_effects_state_artifact = c
      .build_module_graph_artifact
      .side_effects_state_artifact
      .clone();
    let mut chunks = BuildChunkGraphArtifact::default();
    split::restore(&mut chunks, &c.build_chunk_graph_artifact);
    Self {
      modules: modules.into(),
      exports: c.exports_info_artifact.snapshot().into(),
      redirects: SideEffectsOptimizeArtifact::default().into(),
      async_modules: c
        .async_modules_artifact
        .iter()
        .copied()
        .collect::<AsyncModulesArtifact>()
        .into(),
      cache: ModuleGraphCacheArtifact::default().into(),
      ids: ModuleIdsArtifact::default().into(),
      chunks,
      diagnostics: c.diagnostics().to_vec(),
    }
  }

  fn swap(&mut self, c: &mut Compilation) {
    swap(&mut self.modules, &mut c.build_module_graph_artifact);
    swap(&mut self.exports, &mut c.exports_info_artifact);
    swap(&mut self.redirects, &mut c.side_effects_optimize_artifact);
    swap(&mut self.async_modules, &mut c.async_modules_artifact);
    swap(&mut self.cache, &mut c.module_graph_cache_artifact);
    swap(&mut self.ids, &mut c.module_ids_artifact);
    swap(&mut self.chunks, &mut c.build_chunk_graph_artifact);
    swap(&mut self.diagnostics, c.diagnostics_mut());
  }

  /// JS graph accessors resolve against the compiler's stable Compilation address.
  /// Install only trial data there while the awaited afterEmit tap has exclusive
  /// access. Assets, runtime modules and code generation results stay in place.
  pub fn enter(mut self, compilation: &mut Compilation) -> TrialScope<'_> {
    self.swap(compilation);
    compilation.module_graph_cache_artifact.freeze();
    TrialScope {
      compilation,
      emitted: self,
    }
  }
}

pub(super) struct TrialScope<'a> {
  pub compilation: &'a mut Compilation,
  emitted: Graph,
}

impl Drop for TrialScope<'_> {
  fn drop(&mut self) {
    // Restore the emitted graph even on a rejected JS promise or a failed pass.
    self.emitted.swap(self.compilation);
  }
}
