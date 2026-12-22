//! Module concatenation keeps one externally visible root per group.
//! Selection and planning inspect the original graph. Record diagnostics
//! before replacing any modules, while the original connections still exist.
mod apply;
mod bailout;
mod scc;
mod selection;
mod topological;

use std::borrow::Cow;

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

// A module can appear in many async chunks sharing the same runtime.
// Borrow the first set if it already covers the union. Compare members
// directly because distinct runtime names can share a joined runtime key.
fn module_runtime(compilation: &Compilation, id: ModuleIdentifier) -> Cow<'_, RuntimeSpec> {
  let artifact = &compilation.build_chunk_graph_artifact;
  let runtimes = || {
    artifact
      .chunk_graph
      .get_module_runtimes_iter(id, &artifact.chunk_by_ukey)
  };
  let mut iter = runtimes();
  if let Some(first) = iter.next()
    && iter.all(|other| other.is_subset(first))
  {
    return Cow::Borrowed(first);
  }
  Cow::Owned(RuntimeSpec::from_runtimes(runtimes()))
}

#[plugin]
#[derive(Debug, Default)]
pub struct ModuleConcatenationPlugin;

impl ModuleConcatenationPlugin {
  fn concatenate_modules(&self, compilation: &mut Compilation) {
    let logger = compilation.get_logger("rspack.ModuleConcatenationPlugin");
    let start = logger.time("select relevant modules");
    let mut candidates = selection::select_candidates(compilation);
    logger.time_end(start);

    let start = logger.time("find modules to concatenate");
    let groups = topological::plan_groups(
      compilation,
      &mut candidates.nodes,
      &candidates.empty_star_exports,
    );
    logger.time_end(start);

    bailout::record_bailouts(
      compilation,
      &candidates.nodes,
      &candidates.inner_bailouts,
      &groups,
    );
    if groups.is_empty() {
      return;
    }
    apply::prewarm_readable_identifiers(compilation, &candidates.nodes);
    drop(candidates);
    apply::apply_groups(compilation, groups);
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

  self.concatenate_modules(compilation);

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
