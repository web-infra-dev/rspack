use std::mem;

use futures::Future;
use rspack_collections::IdentifierMap;
use rspack_error::Result;
use rspack_util::{fx_hash::FxIndexMap, tracing_preset::TRACING_BENCH_TARGET};
use rustc_hash::{FxHashMap as HashMap, FxHashSet};
use tracing::instrument;

use crate::{
  ArtifactExt, Chunk, ChunkGraph, ChunkGroupByUkey, ChunkGroupUkey, ChunkUkey, Compilation, Logger,
  ModuleIdentifier,
  build_chunk_graph::code_splitter::{CodeSplitter, ModuleReuseInfo},
  fast_set,
  incremental::{IncrementalPasses, Mutation},
};

#[derive(Debug, Default)]
pub struct BuildChunkGraphArtifact {
  pub chunk_graph: ChunkGraph,
  pub chunk_group_by_ukey: ChunkGroupByUkey,
  pub entrypoints: FxIndexMap<String, ChunkGroupUkey>,
  pub async_entrypoints: Vec<ChunkGroupUkey>,
  pub named_chunk_groups: HashMap<String, ChunkGroupUkey>,
  pub named_chunks: HashMap<String, ChunkUkey>,
  pub(crate) code_splitter: CodeSplitter,
  pub module_idx: IdentifierMap<(u32, u32)>,
  pub(crate) runtime_chunks: Option<FxHashSet<ChunkUkey>>,
}

impl BuildChunkGraphArtifact {
  pub fn add_named_chunk(&mut self, name: String) -> rspack_error::Result<(ChunkUkey, bool)> {
    if let Some(key) = self.named_chunks.get(&name).copied() {
      assert!(self.chunk_graph.chunks.contains(&key));
      return Ok((key, false));
    }
    let key = self
      .chunk_graph
      .create_chunk(Some(name.clone()), crate::ChunkKind::Normal)?;
    self.named_chunks.insert(name, key);
    Ok((key, true))
  }

  pub fn remove_chunk(&mut self, key: &ChunkUkey) -> Option<crate::Chunk> {
    let chunk = self
      .chunk_graph
      .remove_chunk(key, &mut self.chunk_group_by_ukey)?;
    self.named_chunks.retain(|_, stored| stored != key);
    Some(chunk)
  }

  pub fn is_runtime_chunk(&self, chunk: &Chunk) -> bool {
    match &self.runtime_chunks {
      Some(runtime_chunks) => runtime_chunks.contains(&chunk.ukey()),
      None => chunk.has_runtime(&self.chunk_group_by_ukey),
    }
  }

  pub(crate) fn set_code_splitter(&mut self, code_splitter: CodeSplitter) {
    fast_set(&mut self.code_splitter, code_splitter);
  }

  // we can skip rebuilding chunk graph if none of modules
  // has changed its outgoings
  // we don't need to check if module has changed its incomings
  // if it changes, the incoming module changes its outgoings as well
  fn get_reuse_info(
    &self,
    this_compilation: &Compilation,
  ) -> Option<Vec<(ModuleIdentifier, ModuleReuseInfo)>> {
    self.get_reuse_info_legacy(this_compilation)
  }

  fn get_reuse_info_legacy(
    &self,
    this_compilation: &Compilation,
  ) -> Option<Vec<(ModuleIdentifier, ModuleReuseInfo)>> {
    let logger = this_compilation.get_logger("rspack.Compilation.codeSplittingCache");

    if !this_compilation.entries.keys().eq(
      this_compilation
        .build_chunk_graph_artifact
        .entrypoints
        .keys(),
    ) {
      logger.log("entrypoints change detected, rebuilding chunk graph");
      return None;
    }

    let Some(mutations) = this_compilation
      .incremental
      .mutations_read(IncrementalPasses::BUILD_MODULE_GRAPH)
    else {
      logger.log("incremental for build module graph disabled, rebuilding chunk graph");
      // if disable incremental for build module graph phase, we can't skip rebuilding
      return None;
    };

    // if we have module removal, we can't skip rebuilding
    if mutations
      .iter()
      .any(|mutation| matches!(mutation, Mutation::ModuleRemove { .. }))
    {
      logger.log("module removal detected, rebuilding chunk graph");
      return None;
    }

    let module_graph = this_compilation.get_module_graph();
    let mut affected_modules = mutations.get_affected_modules_with_module_graph(module_graph);
    let previous_modules_map = &this_compilation
      .build_chunk_graph_artifact
      .code_splitter
      .block_modules_runtime_map;

    if previous_modules_map.is_empty() {
      logger.log("no cache detected, rebuilding chunk graph");
      return None;
    }

    // A dependency condition may change when exports usage changes even if its
    // owning module was not rebuilt. Revalidate every conditional module that
    // contributed to the cached chunk graph in addition to mutated modules.
    affected_modules.extend(self.code_splitter.cached_conditional_modules());

    let mut reuse_info = Vec::with_capacity(affected_modules.len());
    for module in affected_modules {
      let Some(info) = self
        .code_splitter
        .get_module_reuse_info(module, this_compilation)
      else {
        logger.log(format!("module topology change detected: {module}"));
        return None;
      };
      reuse_info.push((module, info));
    }

    Some(reuse_info)
  }

  /// Reset cached chunks back to the initial render state.
  ///
  /// webpack creates fresh `Chunk` instances for every compilation, and
  /// `Chunk.rendered` starts as `false` in the constructor. Rspack can reuse
  /// cached chunks across incremental compilations, so we need to restore the
  /// same state before running the next sealing/rendering pipeline.
  fn reset_chunk_rendered_state(&mut self) {
    for chunk in self.chunk_graph.chunks.values_mut() {
      chunk.set_rendered(false);
    }
  }

  fn reset_for_rebuild(&mut self) {
    self.chunk_graph = Default::default();
    self.chunk_group_by_ukey = Default::default();
    self.entrypoints.clear();
    self.async_entrypoints.clear();
    self.named_chunk_groups.clear();
    self.named_chunks.clear();
    self.set_code_splitter(Default::default());
    self.module_idx.clear();
    self.runtime_chunks = None;
  }
}

#[instrument(name = "Compilation:code_splitting",target=TRACING_BENCH_TARGET, skip_all)]
pub(crate) async fn use_code_splitting_cache<'a, T, F>(
  compilation: &'a mut Compilation,
  task: T,
) -> Result<()>
where
  T: Fn(&'a mut Compilation) -> F,
  F: Future<Output = Result<&'a mut Compilation>>,
{
  compilation
    .build_chunk_graph_artifact
    .reset_chunk_rendered_state();

  if !compilation.incremental.enabled() {
    task(compilation).await?;
    return Ok(());
  }

  let incremental_code_splitting = compilation
    .incremental
    .passes_enabled(IncrementalPasses::BUILD_CHUNK_GRAPH);
  let reuse_info = if incremental_code_splitting {
    compilation
      .build_chunk_graph_artifact
      .get_reuse_info(compilation)
  } else {
    None
  };

  if let Some(reuse_info) = reuse_info {
    // A rebuilt module can gain a condition while its connection stays active.
    // Keep tracking it so later export usage changes invalidate the reused graph.
    compilation
      .build_chunk_graph_artifact
      .code_splitter
      .update_conditional_modules(reuse_info);
    let module_idx = &compilation.build_chunk_graph_artifact.module_idx;
    let module_graph = compilation
      .build_module_graph_artifact
      .get_module_graph_mut();
    for (m, (pre, post)) in module_idx.iter() {
      let mgm = module_graph.module_graph_module_by_identifier_mut(m);
      mgm.pre_order_index = Some(*pre);
      mgm.post_order_index = Some(*post);
    }

    return Ok(());
  }

  // Incremental chunk graph reuse did not apply, so clear the recovered
  // artifact to avoid stale data.
  compilation.build_chunk_graph_artifact.reset_for_rebuild();

  let compilation = task(compilation).await?;
  let mg = compilation.get_module_graph();
  let mut map = IdentifierMap::default();
  for (mid, mgm) in mg.module_graph_modules() {
    let (Some(pre), Some(post)) = (mgm.pre_order_index, mgm.post_order_index) else {
      continue;
    };

    map.insert(*mid, (pre, post));
  }
  compilation.build_chunk_graph_artifact.module_idx = map;
  Ok(())
}

impl ArtifactExt for BuildChunkGraphArtifact {
  const PASS: IncrementalPasses = IncrementalPasses::BUILD_CHUNK_GRAPH;
  fn should_recover(incremental: &crate::incremental::Incremental) -> bool {
    incremental.passes_enabled(IncrementalPasses::BUILD_CHUNK_GRAPH)
  }
  fn recover(_incremental: &crate::incremental::Incremental, new: &mut Self, old: &mut Self) {
    new.code_splitter = mem::take(&mut old.code_splitter);
    new.runtime_chunks = None;
    rayon::scope(|s| {
      s.spawn(|_| new.chunk_graph.clone_from(&old.chunk_graph));
      s.spawn(|_| new.chunk_group_by_ukey.clone_from(&old.chunk_group_by_ukey));

      s.spawn(|_| new.async_entrypoints.clone_from(&old.async_entrypoints));
      s.spawn(|_| new.named_chunk_groups.clone_from(&old.named_chunk_groups));
      s.spawn(|_| new.named_chunks.clone_from(&old.named_chunks));
      s.spawn(|_| {
        new.entrypoints.clone_from(&old.entrypoints);
        new.module_idx.clone_from(&old.module_idx);
      });
    });
  }
}
