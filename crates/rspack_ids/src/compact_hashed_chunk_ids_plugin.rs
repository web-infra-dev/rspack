use rayon::prelude::*;
use rspack_core::{
  ChunkByUkey, ChunkNamedIdArtifact, Compilation, CompilationChunkIds, Plugin,
  chunk_graph_chunk::ChunkId, incremental::IncrementalPasses,
};
use rspack_error::{Diagnostic, Result, error};
use rspack_hook::{plugin, plugin_hook};
use rustc_hash::{FxBuildHasher, FxHashMap, FxHashSet};

use crate::{
  compact_hashed_id::{
    CompactHashedIdAssigner, FULL_LOWERCASE_ALPHANUMERIC_LENGTH, MAX_REHASH_ATTEMPTS,
    hash_lowercase_alphanumeric, normalize_min_length, validate_min_length,
  },
  id_helpers::{
    NaturalChunkCompareCache, compare_chunks_natural, get_full_chunk_name, get_used_chunk_ids,
  },
};

#[derive(Debug, Clone, Default)]
pub struct CompactHashedChunkIdsPluginOptions {
  pub min_length: Option<usize>,
  pub salt: Option<u32>,
}

#[plugin]
#[derive(Debug)]
pub struct CompactHashedChunkIdsPlugin {
  min_length: usize,
  salt: u32,
}

impl Default for CompactHashedChunkIdsPlugin {
  fn default() -> Self {
    Self::new(Default::default())
  }
}

impl CompactHashedChunkIdsPlugin {
  pub fn new(options: CompactHashedChunkIdsPluginOptions) -> Self {
    Self::new_inner(
      normalize_min_length(options.min_length),
      options.salt.unwrap_or_default(),
    )
  }
}

#[plugin_hook(CompilationChunkIds for CompactHashedChunkIdsPlugin)]
async fn chunk_ids(
  &self,
  compilation: &Compilation,
  chunk_by_ukey: &mut ChunkByUkey,
  _named_chunk_ids_artifact: &mut ChunkNamedIdArtifact,
  diagnostics: &mut Vec<Diagnostic>,
) -> Result<()> {
  if let Some(diagnostic) = compilation.incremental.disable_passes(
    IncrementalPasses::CHUNK_IDS | IncrementalPasses::MODULES_HASHES,
    "CompactHashedChunkIdsPlugin (optimization.chunkIds = \"compact-hashed\")",
    "it requires calculating the id of all the chunks, which is a global effect",
  ) && let Some(diagnostic) = diagnostic
  {
    diagnostics.push(diagnostic);
  }

  validate_min_length(
    self.min_length,
    FULL_LOWERCASE_ALPHANUMERIC_LENGTH,
    "CompactHashedChunkIdsPlugin",
  )?;

  // [name] falls back to the chunk id for unnamed chunks. Reserve names as well as
  // preassigned ids to avoid filename collisions, including on case-insensitive file systems.
  let used_ids = get_used_chunk_ids(chunk_by_ukey)
    .into_iter()
    .chain(
      chunk_by_ukey
        .values()
        .filter_map(|chunk| chunk.name().map(str::to_owned)),
    )
    .map(|mut id| {
      id.make_ascii_lowercase();
      id
    })
    .collect::<FxHashSet<_>>();
  let chunk_graph = &compilation.build_chunk_graph_artifact.chunk_graph;
  let module_graph = compilation.get_module_graph();
  let module_graph_cache = &compilation.module_graph_cache_artifact;
  let context = compilation.options.context.as_ref();
  let chunks = chunk_by_ukey
    .values()
    .filter(|chunk| chunk.id().is_none())
    .collect::<Vec<_>>();

  let hash_name = |name: &str| hash_lowercase_alphanumeric(name, self.salt);
  let mut chunks_with_hashes = chunks
    .into_par_iter()
    .map(|chunk| -> Result<_> {
      let name = get_full_chunk_name(
        chunk,
        chunk_graph,
        &compilation.build_chunk_graph_artifact.chunk_group_by_ukey,
        module_graph,
        module_graph_cache,
        &compilation
          .build_module_graph_artifact
          .side_effects_state_artifact,
        context,
        &compilation.exports_info_artifact,
      )?;
      Ok((chunk, hash_name(&name), name))
    })
    .collect::<Result<Vec<_>>>()?;

  // Order by hash so that chunks sharing a hash prefix keep the same short id across rebuilds.
  // Ordering by the chunk graph instead lets runtime changes reorder them and swap ids, which breaks
  // id-stable consumers such as HMR.
  let mut chunk_compare_cache = NaturalChunkCompareCache::default();
  chunks_with_hashes.sort_unstable_by(|(a, hash_a, _), (b, hash_b, _)| {
    hash_a.cmp(hash_b).then_with(|| {
      compare_chunks_natural(
        chunk_graph,
        &compilation.build_chunk_graph_artifact.chunk_group_by_ukey,
        &compilation.module_ids_artifact,
        a,
        b,
        &mut chunk_compare_cache,
      )
    })
  });

  let mut chunk_key_to_id =
    FxHashMap::with_capacity_and_hasher(chunks_with_hashes.len(), FxBuildHasher::default());
  let mut id_assigner = CompactHashedIdAssigner::new(self.min_length, used_ids);
  for (chunk, hash, name) in chunks_with_hashes {
    let Some(chunk_id) = id_assigner.assign::<ChunkId>(&name, hash, hash_name) else {
      return Err(error!(
        "Unable to assign a unique compact-hashed id to chunk '{:?}' after {MAX_REHASH_ATTEMPTS} rehash attempts",
        chunk.ukey()
      ));
    };

    chunk_key_to_id.insert(chunk.ukey(), chunk_id);
  }

  for (chunk_ukey, id) in chunk_key_to_id {
    chunk_by_ukey.expect_get_mut(&chunk_ukey).set_id(id);
  }

  Ok(())
}

impl Plugin for CompactHashedChunkIdsPlugin {
  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx.compilation_hooks.chunk_ids.tap(chunk_ids::new(self));
    Ok(())
  }
}
