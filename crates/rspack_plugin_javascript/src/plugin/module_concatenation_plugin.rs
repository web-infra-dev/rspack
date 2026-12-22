//! Module concatenation keeps one externally visible root per group.
//! Selection and planning inspect the original graph. Record diagnostics
//! before replacing any modules, while the original connections still exist.
mod apply;
mod bailout;
mod scc;
mod selection;
mod topological;

use rspack_collections::IdentifierIndexSet;
use rspack_core::{
  Compilation, CompilationOptimizeChunkModules, Logger, ModuleIdentifier, Plugin, RuntimeSpec,
  incremental::IncrementalPasses,
};
use rspack_error::Result;
use rspack_hook::{plugin, plugin_hook};

/// A single factory and its members, including the root itself.
#[derive(Debug, Clone)]
pub struct ConcatConfiguration {
  pub root_module: ModuleIdentifier,
  runtime: Option<RuntimeSpec>,
  modules: IdentifierIndexSet,
}

impl ConcatConfiguration {
  pub fn new(root_module: ModuleIdentifier, runtime: Option<RuntimeSpec>) -> Self {
    let mut modules = IdentifierIndexSet::default();
    modules.insert(root_module);

    ConcatConfiguration {
      root_module,
      runtime,
      modules,
    }
  }

  fn add(&mut self, module: ModuleIdentifier) {
    self.modules.insert(module);
  }
}

#[plugin]
#[derive(Debug, Default)]
pub struct ModuleConcatenationPlugin;

impl ModuleConcatenationPlugin {
  async fn optimize_chunk_modules_impl(&self, compilation: &mut Compilation) -> Result<()> {
    let logger = compilation.get_logger("rspack.ModuleConcatenationPlugin");
    let start = logger.time("select relevant modules");
    let mut candidates = selection::select(compilation);
    logger.time_end(start);

    let start = logger.time("find modules to concatenate");
    let groups = topological::plan(
      compilation,
      &mut candidates.nodes,
      &candidates.empty_star_exports,
    );
    logger.time_end(start);

    bailout::record(compilation, &candidates.nodes, &candidates.inner_bailouts);
    if groups.is_empty() {
      return Ok(());
    }
    apply::prewarm_names(compilation, &candidates.nodes);
    drop(candidates);
    apply::apply_groups(compilation, groups).await
  }
}

#[plugin_hook(CompilationOptimizeChunkModules for ModuleConcatenationPlugin)]
async fn optimize_chunk_modules(&self, compilation: &mut Compilation) -> Result<Option<bool>> {
  if let Some(diagnostic) = compilation.incremental.disable_passes(
    IncrementalPasses::MODULES_HASHES
    | IncrementalPasses::MODULE_IDS
    | IncrementalPasses::CHUNK_IDS
    | IncrementalPasses::CHUNKS_RUNTIME_REQUIREMENTS
    | IncrementalPasses::CHUNKS_HASHES,
    "ModuleConcatenationPlugin (optimization.concatenateModules = true)",
    "it requires calculating the modules that can be concatenated based on all the modules, which is a global effect",
  ) && let Some(diagnostic) = diagnostic {
      compilation.push_diagnostic(diagnostic);
  }

  self.optimize_chunk_modules_impl(compilation).await?;

  Ok(None)
}

impl Plugin for ModuleConcatenationPlugin {
  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx
      .compilation_hooks
      .optimize_chunk_modules
      .tap(optimize_chunk_modules::new(self));
    Ok(())
  }
}
