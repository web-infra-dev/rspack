use async_trait::async_trait;

use super::*;
use crate::compilation::pass::PassExt;

pub struct OptimizeChunkModulesPass;

#[async_trait]
impl PassExt for OptimizeChunkModulesPass {
  fn name(&self) -> &'static str {
    "optimize chunk modules"
  }

  fn incremental_passes(&self) -> IncrementalPasses {
    IncrementalPasses::OPTIMIZE_CHUNK_MODULES
  }

  async fn run_pass(&self, compilation: &mut Compilation) -> Result<()> {
    let driver = compilation.plugin_driver.clone();
    driver
      .compilation_hooks
      .optimize_chunk_modules
      .call(compilation)
      .await
      .map_err(|e| e.wrap_err("caused by plugins in Compilation.hooks.optimizeChunkModules"))?;

    driver
      .compilation_hooks
      .after_optimize_chunk_modules
      .call(compilation)
      .await
      .map_err(|e| e.wrap_err("caused by plugins in Compilation.hooks.afterOptimizeChunkModules"))
  }
}
