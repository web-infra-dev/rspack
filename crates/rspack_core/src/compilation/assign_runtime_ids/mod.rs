use async_trait::async_trait;
use rspack_error::Result;

use super::*;
use crate::{ChunkGroup, compilation::pass::PassExt};

pub struct AssignRuntimeIdsPass;

#[async_trait]
impl PassExt for AssignRuntimeIdsPass {
  fn name(&self) -> &'static str {
    "assign runtime ids"
  }

  async fn run_pass(&self, compilation: &mut Compilation) -> Result<()> {
    fn process_entrypoint(
      entrypoint_ukey: &ChunkGroupUkey,
      chunk_group_by_ukey: &ChunkGroupByUkey,
      chunk_by_ukey: &ChunkSlotMap<Chunk>,
      chunk_graph: &mut crate::chunk_graph::ChunkGraphTopology,
    ) {
      let entrypoint = chunk_group_by_ukey.expect_get(entrypoint_ukey);
      let runtime = entrypoint
        .kind
        .get_entry_options()
        .and_then(|o| match &o.runtime {
          Some(EntryRuntime::String(s)) if !s.is_empty() => Some(s.to_owned()),
          _ => None,
        })
        .or_else(|| entrypoint.name().map(|n| n.to_string()));
      if let (Some(runtime), Some(chunk)) = (
        runtime,
        chunk_by_ukey.get(&entrypoint.get_runtime_chunk(chunk_group_by_ukey)),
      ) {
        chunk_graph.set_runtime_id(runtime, chunk.id().map(|id| id.to_string()));
      }
    }

    for i in compilation.build_chunk_graph_artifact.entrypoints.iter() {
      process_entrypoint(
        i.1,
        &compilation.build_chunk_graph_artifact.chunk_group_by_ukey,
        &compilation.build_chunk_graph_artifact.chunk_graph.chunks,
        &mut compilation.build_chunk_graph_artifact.chunk_graph.topology,
      )
    }
    for i in compilation
      .build_chunk_graph_artifact
      .async_entrypoints
      .iter()
    {
      process_entrypoint(
        i,
        &compilation.build_chunk_graph_artifact.chunk_group_by_ukey,
        &compilation.build_chunk_graph_artifact.chunk_graph.chunks,
        &mut compilation.build_chunk_graph_artifact.chunk_graph.topology,
      )
    }

    let graph = &mut compilation.build_chunk_graph_artifact;
    let runtime_chunks =
      ChunkGroup::collect_runtime_chunks(&graph.chunk_group_by_ukey, &graph.chunk_graph.chunks);
    if compilation.hot {
      ChunkGroup::assign_hmr_loading_chunks(
        &mut graph.chunk_group_by_ukey,
        &graph.chunk_graph.chunks,
        &runtime_chunks,
      );
    }
    graph.runtime_chunks = Some(runtime_chunks);

    Ok(())
  }
}
