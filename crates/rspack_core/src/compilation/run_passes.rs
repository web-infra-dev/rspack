use super::{
  after_process_assets::AfterProcessAssetsPass, after_seal::AfterSealPass,
  assign_runtime_ids::AssignRuntimeIdsPass, build_chunk_graph::pass::BuildChunkGraphPass,
  build_module_graph::pass::BuildModuleGraphPhasePass, chunk_ids::ChunkIdsPass,
  code_generation::CodeGenerationPass, create_chunk_assets::CreateChunkAssetsPass,
  create_hash::CreateHashPass, create_module_assets::CreateModuleAssetsPass,
  create_module_hashes::CreateModuleHashesPass, finish_modules::FinishModulesPhasePass,
  module_ids::ModuleIdsPass, optimize_chunk_modules::OptimizeChunkModulesPass,
  optimize_chunks::OptimizeChunksPass, optimize_code_generation::OptimizeCodeGenerationPass,
  optimize_dependencies::OptimizeDependenciesPass, optimize_modules::OptimizeModulesPass,
  optimize_tree::OptimizeTreePass, pass::PassExt, process_assets::ProcessAssetsPass,
  runtime_requirements::RuntimeRequirementsPass, seal::SealPass, *,
};
use crate::{Compilation, SharedPluginDriver, artifacts::IncrementalArtifacts};

impl Compilation {
  pub async fn run_passes(&mut self, plugin_driver: SharedPluginDriver) -> Result<()> {
    self.run_passes_impl(plugin_driver, None).await
  }

  pub(crate) async fn run_passes_with_incremental_artifacts(
    &mut self,
    plugin_driver: SharedPluginDriver,
    incremental_artifacts: &mut IncrementalArtifacts,
  ) -> Result<()> {
    self
      .run_passes_impl(plugin_driver, Some(incremental_artifacts))
      .await
  }

  async fn run_passes_impl(
    &mut self,
    _plugin_driver: SharedPluginDriver,
    mut incremental_artifacts: Option<&mut IncrementalArtifacts>,
  ) -> Result<()> {
    const PASSES: &[&dyn PassExt] = &[
      &BuildModuleGraphPhasePass,
      &FinishModulesPhasePass,
      &SealPass,
      &OptimizeDependenciesPass,
      &BuildChunkGraphPass,
      &OptimizeModulesPass,
      &OptimizeChunksPass,
      &OptimizeTreePass,
      &OptimizeChunkModulesPass,
      &ModuleIdsPass,
      &ChunkIdsPass,
      &AssignRuntimeIdsPass,
      &OptimizeCodeGenerationPass,
      &CreateModuleHashesPass,
      &CodeGenerationPass,
      &RuntimeRequirementsPass,
      &CreateHashPass,
      &CreateModuleAssetsPass,
      &CreateChunkAssetsPass,
      &ProcessAssetsPass,
      &AfterProcessAssetsPass,
      &AfterSealPass,
    ];
    self.module_static_cache.enable_new_cache();

    for &pass in PASSES {
      pass::run(pass, self, incremental_artifacts.as_deref_mut()).await?;
    }

    self.module_static_cache.disable_cache();

    Ok(())
  }
}
