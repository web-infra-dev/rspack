//! Plan one public factory per concatenation group against the original graphs.
//! Only the replacement phase changes module connections or chunk membership.

mod bailout_reasons;
mod candidates;
mod graph_updates;
mod grouping;

use std::borrow::Cow;

use rspack_collections::{IdentifierIndexSet, SsoHashSet};
use rspack_core::{
  ChunkUkey, Compilation, CompilationOptimizeChunkModules, Logger, ModuleIdentifier, Plugin,
  RuntimeSpec, incremental::IncrementalPasses,
};
use rspack_error::Result;
use rspack_hook::{plugin, plugin_hook};

#[plugin]
#[derive(Debug, Default)]
pub struct ModuleConcatenationPlugin;

impl ModuleConcatenationPlugin {
  fn concatenate_modules(&self, compilation: &mut Compilation) {
    let logger = compilation.get_logger("rspack.ModuleConcatenationPlugin");
    let total = logger.time("concatenate modules");

    let start = logger.time("select relevant modules");
    let candidates = candidates::select(compilation);
    logger.time_end(start);

    let start = logger.time("find modules to concatenate");
    let groups = grouping::plan(compilation, &candidates);
    logger.time_end(start);

    // Diagnostics need the original connections, including ungrouped importers.
    bailout_reasons::record_group_bailouts(compilation, &candidates, &groups);
    drop(candidates);

    if !groups.is_empty() {
      graph_updates::apply_group_replacements(compilation, groups);
    }
    logger.time_end(total);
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

  // Enter the Rayon pool once for all parallel passes in this synchronous phase.
  rayon::scope(|_| self.concatenate_modules(compilation));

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

/// A single factory and its members, including the root itself.
#[derive(Debug, Clone)]
pub struct ConcatConfiguration {
  pub root_module: ModuleIdentifier,
  runtime: Option<RuntimeSpec>,
  modules: IdentifierIndexSet,
  // A root may be an inner module in independent runtimes. Only replace
  // its factory in the chunks where it is still a root.
  replacement_chunks: Option<Box<SsoHashSet<ChunkUkey>>>,
}

impl ConcatConfiguration {
  pub fn new(root_module: ModuleIdentifier, runtime: Option<RuntimeSpec>) -> Self {
    Self::with_capacity(root_module, runtime, 1)
  }

  fn with_capacity(
    root_module: ModuleIdentifier,
    runtime: Option<RuntimeSpec>,
    capacity: usize,
  ) -> Self {
    let mut modules = IdentifierIndexSet::with_capacity_and_hasher(capacity, Default::default());
    modules.insert(root_module);

    ConcatConfiguration {
      root_module,
      runtime,
      modules,
      replacement_chunks: None,
    }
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
