use rspack_collections::IdentifierMap;
use rustc_hash::FxHashMap as HashMap;

use crate::{AsyncDependenciesBlockIdMap, ChunkGroupUkey, ChunkUkey, ModuleIdentifier};

pub mod chunk_graph_chunk;
pub mod chunk_graph_module;
mod narrow_chunk_loading;
pub use chunk_graph_chunk::{ChunkGraphChunk, ChunkIdMap, ChunkSizeOptions, IndexChunkIdMap};
pub use chunk_graph_module::{ChunkGraphModule, ModuleId, ModuleIdMap};

#[derive(Debug, Clone, Default)]
pub struct ChunkGraph {
  /// If a module is imported dynamically, it will be assigned to a unique ChunkGroup
  pub(crate) block_to_chunk_group_ukey: AsyncDependenciesBlockIdMap<ChunkGroupUkey>,
  /// Order-preserving subsets of a shared group's loading chunks, keyed by import site.
  pub(crate) block_loading_chunks: AsyncDependenciesBlockIdMap<Vec<ChunkUkey>>,

  pub(crate) chunk_graph_module_by_module_identifier: IdentifierMap<ChunkGraphModule>,
  chunk_graph_chunk_by_chunk_ukey: HashMap<ChunkUkey, ChunkGraphChunk>,

  runtime_ids: HashMap<String, Option<String>>,
}

impl ChunkGraph {
  pub fn is_entry_module(&self, module_id: &ModuleIdentifier) -> bool {
    let cgm = self.expect_chunk_graph_module(*module_id);
    cgm
      .extras
      .as_ref()
      .is_some_and(|extras| !extras.entry_in_chunks.is_empty())
  }
}
