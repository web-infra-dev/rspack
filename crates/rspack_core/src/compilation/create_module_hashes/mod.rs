use async_trait::async_trait;

use super::*;
use crate::{ConcatenatedModule, compilation::pass::PassExt, logger::Logger};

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
        .get_module_runtimes_iter(*mi, &compilation.build_chunk_graph_artifact.chunk_by_ukey);
      let Some(first) = runtimes.next() else {
        continue;
      };
      let changed = if matches!(previous.mode, RuntimeMode::SingleEntry) {
        previous
          .single_runtime
          .as_ref()
          .expect("should have single runtime for single entry")
          != first
          || runtimes.any(|r| r != first)
      } else {
        let keys = std::iter::once(first)
          .chain(runtimes)
          .map(get_runtime_key)
          .collect::<HashSet<_>>();
        keys.len() != previous.map.len() || previous.map.keys().any(|k| !keys.contains(k))
      };
      if changed {
        modules.insert(*mi);
      }
    }

    add_importers_of_changed_cycles(compilation, &mut modules);

    tracing::debug!(target: incremental::TRACING_TARGET, passes = %IncrementalPasses::MODULES_HASHES, %mutations, ?modules);
    let logger = compilation.get_logger("rspack.incremental.modulesHashes");
    logger.log(format!(
      "{} modules are affected, {} in total",
      modules.len(),
      mg.modules_len()
    ));

    modules
  } else {
    compilation
      .get_module_graph()
      .modules_keys()
      .copied()
      .collect()
  };
  create_module_hashes(compilation, create_module_hashes_modules).await?;

  if compilation
    .incremental
    .passes_enabled(IncrementalPasses::MODULES_HASHES)
  {
    let circular_modules = compilation
      .circular_modules
      .modules()
      .cloned()
      .unwrap_or_default();
    compilation
      .cgm_hash_artifact
      .set_circular_modules(circular_modules);
  }
  Ok(())
}

fn add_importers_of_changed_cycles(compilation: &Compilation, modules: &mut IdentifierSet) {
  let Some(current) = compilation.circular_modules.modules() else {
    return;
  };
  let changed = compilation
    .cgm_hash_artifact
    .circular_modules()
    .symmetric_difference(current)
    .copied()
    .collect::<IdentifierSet>();
  if changed.is_empty() {
    return;
  }
  let module_graph = compilation.get_module_graph();
  for (identifier, module) in module_graph.modules() {
    let root = module
      .downcast_ref::<ConcatenatedModule>()
      .map_or(*identifier, |module| module.get_root());
    if changed.contains(&root) {
      modules.extend(
        module_graph
          .get_incoming_connections(identifier)
          .filter_map(|connection| connection.original_module_identifier)
          .filter(|importer| module_graph.module_by_identifier(importer).is_some()),
      );
    }
  }
}

#[instrument("Compilation:create_module_hashes", skip_all)]
pub async fn create_module_hashes(
  compilation: &mut Compilation,
  modules: IdentifierSet,
) -> Result<()> {
  let mg = compilation.get_module_graph();
  let chunk_graph = &compilation.build_chunk_graph_artifact.chunk_graph;
  let chunk_by_ukey = &compilation.build_chunk_graph_artifact.chunk_by_ukey;
  let compilation_ref = &*compilation;

  let module_identifiers: Vec<_> = modules.into_iter().collect();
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
              hashes.set(runtime.clone(), hash);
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
