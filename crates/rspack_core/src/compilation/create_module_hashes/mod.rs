use async_trait::async_trait;

use super::*;
use crate::{TinyBitSet, compilation::pass::PassExt, logger::Logger};

pub struct CreateModuleHashesPass;

#[async_trait]
impl PassExt for CreateModuleHashesPass {
  fn name(&self) -> &'static str {
    "create module hashes"
  }

  fn incremental_passes(&self) -> IncrementalPasses {
    IncrementalPasses::MODULES_HASHES
  }

  async fn run_pass(&self, compilation: &mut Compilation) -> Result<()> {
    create_module_hashes_pass_impl(compilation).await
  }
}

async fn create_module_hashes_pass_impl(compilation: &mut Compilation) -> Result<()> {
  // Check if MODULES_HASHES pass is disabled, and clear artifact if needed
  if !compilation
    .incremental
    .passes_enabled(IncrementalPasses::MODULES_HASHES)
  {
    compilation.cgm_hash_artifact.clear();
  }

  let create_module_hashes_modules = if let Some(mutations) = compilation
    .incremental
    .mutations_read(IncrementalPasses::MODULES_HASHES)
    && !compilation.cgm_hash_artifact.is_empty()
  {
    let revoked_modules = mutations.iter().filter_map(|mutation| match mutation {
      Mutation::ModuleRemove { module } => Some(*module),
      _ => None,
    });
    for revoked_module in revoked_modules {
      compilation.cgm_hash_artifact.remove(&revoked_module);
    }
    let mut modules = mutations.get_affected_modules_with_chunk_graph(compilation);

    // check if module runtime changes
    let mg = compilation.get_module_graph();
    for mi in mg.modules_keys() {
      let Some(previous) = compilation.cgm_hash_artifact.get_runtime_map(mi) else {
        continue;
      };
      let mut runtimes = compilation
        .build_chunk_graph_artifact
        .chunk_graph
        .get_module_runtimes_iter(*mi, &compilation.build_chunk_graph_artifact.chunk_by_ukey)
        .map(RuntimeSpec::bits);
      let changed = match previous {
        RuntimeSpecMap::SingleEntry {
          runtime: existing, ..
        } => runtimes.next() != Some(existing) || runtimes.any(|r| r != existing),
        RuntimeSpecMap::Map { index, .. } => {
          // Several chunks can contribute the same runtime.
          let mut seen = TinyBitSet::default();
          let all_known = runtimes.all(|runtime| {
            let Some(&slot) = index.get(runtime) else {
              return false;
            };
            seen.insert(slot as usize);
            true
          });
          !all_known || seen.len() != index.len()
        }
        RuntimeSpecMap::Empty => runtimes.next().is_some(),
      };
      if changed {
        modules.insert(*mi);
      }
    }

    tracing::debug!(target: incremental::TRACING_TARGET, passes = %IncrementalPasses::MODULES_HASHES, %mutations, ?modules);
    let logger = compilation.get_logger("rspack.incremental.modulesHashes");
    logger.log(format!(
      "{} modules are affected, {} in total",
      modules.len(),
      mg.modules_len()
    ));

    modules.into_iter().collect()
  } else {
    compilation
      .get_module_graph()
      .modules_keys()
      .copied()
      .collect()
  };
  create_module_hashes(compilation, create_module_hashes_modules).await
}

#[instrument("Compilation:create_module_hashes", skip_all)]
pub async fn create_module_hashes(
  compilation: &mut Compilation,
  module_identifiers: Vec<ModuleIdentifier>,
) -> Result<()> {
  let mg = compilation.get_module_graph();
  let chunk_graph = &compilation.build_chunk_graph_artifact.chunk_graph;
  let chunk_by_ukey = &compilation.build_chunk_graph_artifact.chunk_by_ukey;
  let compilation_ref = &*compilation;

  let tasks = rayon::current_num_threads().saturating_mul(4).max(1);
  let batch_size = (module_identifiers.len() / tasks).max(1);
  let results = rspack_parallel::scope::<_, Vec<Result<_>>>(|token| {
    for batch in module_identifiers.chunks(batch_size) {
      let s = unsafe { token.used((compilation_ref, &mg, chunk_graph, chunk_by_ukey, batch)) };
      s.spawn(
        move |(compilation, mg, chunk_graph, chunk_by_ukey, batch)| async move {
          let hash_module = async |module_identifier| {
            let mut hashes = RuntimeSpecMap::new();
            let module = mg
              .module_by_identifier(&module_identifier)
              .expect("should have module");
            for runtime in chunk_graph.get_module_runtimes_iter(module_identifier, chunk_by_ukey) {
              let hash = module.get_runtime_hash(compilation, Some(runtime)).await?;
              hashes.set(runtime.bits().clone(), hash);
            }
            Ok((module_identifier, hashes))
          };
          let mut batch_results = Vec::with_capacity(batch.len());
          for &module_identifier in batch {
            batch_results.push(hash_module(module_identifier).await);
          }
          batch_results
        },
      );
    }
  })
  .await
  .into_iter()
  .map(|r| r.to_rspack_result())
  .collect::<Result<Vec<_>>>()?;

  if compilation.cgm_hash_artifact.is_empty() {
    compilation
      .cgm_hash_artifact
      .reserve(module_identifiers.len());
  }
  for result in results.into_iter().flatten() {
    let (module, hashes) = result?;
    if ChunkGraph::set_module_hashes(compilation, module, hashes)
      && let Some(mut mutations) = compilation.incremental.mutations_write()
    {
      mutations.add(Mutation::ModuleSetHashes { module });
    }
  }
  Ok(())
}
