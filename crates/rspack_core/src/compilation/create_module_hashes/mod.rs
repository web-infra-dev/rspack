use std::ops::Deref;

use async_trait::async_trait;

use super::*;
use crate::{compilation::pass::PassExt, logger::Logger};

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
      let module_runtimes = compilation
        .build_chunk_graph_artifact
        .chunk_graph
        .get_module_runtimes(*mi, &compilation.build_chunk_graph_artifact.chunk_by_ukey);
      let module_runtime_keys = module_runtimes
        .values()
        .map(get_runtime_key)
        .collect::<HashSet<_>>();

      if let Some(runtime_map) = compilation.cgm_hash_artifact.get_runtime_map(mi) {
        if module_runtimes.is_empty() {
          // module has no runtime, skip
          continue;
        }
        if module_runtimes.len() == 1 {
          // single runtime
          if !matches!(runtime_map.mode, RuntimeMode::SingleEntry)
            || runtime_map
              .single_runtime
              .as_ref()
              .expect("should have single runtime for single entry")
              != module_runtimes
                .values()
                .next()
                .expect("should have at least one runtime")
          {
            modules.insert(*mi);
          }
        } else {
          // multiple runtimes
          if matches!(runtime_map.mode, RuntimeMode::SingleEntry) {
            modules.insert(*mi);
            continue;
          }

          if runtime_map.map.len() != module_runtimes.len() {
            modules.insert(*mi);
            continue;
          }

          for runtime_key in runtime_map.map.keys() {
            if !module_runtime_keys.contains(runtime_key) {
              modules.insert(*mi);
              break;
            }
          }
        }
      }
    }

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
  create_module_hashes(compilation, create_module_hashes_modules).await
}

#[instrument("Compilation:create_module_hashes", skip_all)]
pub async fn create_module_hashes(
  compilation: &mut Compilation,
  modules: IdentifierSet,
) -> Result<()> {
  if modules.is_empty() {
    return Ok(());
  }

  let mg = compilation.get_module_graph();
  let chunk_graph = &compilation.build_chunk_graph_artifact.chunk_graph;
  let chunk_by_ukey = &compilation.build_chunk_graph_artifact.chunk_by_ukey;
  let compilation_ref = &*compilation;

  // Distinct runtime sets can share a key, e.g. ["a", "b"] and ["a_b"].
  // For those keys, cache hashes by runtime members and keep the last hash
  // written to the artifact, as when hashing each chunk in order.
  let mut runtimes_by_key = HashMap::default();
  let mut colliding_runtime_keys = HashSet::default();
  for chunk in chunk_by_ukey.values() {
    let runtime = chunk.runtime();
    let key = get_runtime_key(runtime);
    if runtimes_by_key
      .insert(key, runtime)
      .is_some_and(|previous| previous.deref() != runtime.deref())
    {
      colliding_runtime_keys.insert(key);
    }
  }

  let colliding_runtime_keys = &colliding_runtime_keys;
  let results = rspack_parallel::scope::<_, Result<_>>(|token| {
    for module_identifier in modules {
      let s = unsafe {
        token.used((
          compilation_ref,
          &mg,
          chunk_graph,
          chunk_by_ukey,
          colliding_runtime_keys,
        ))
      };
      s.spawn(
        move |(compilation, mg, chunk_graph, chunk_by_ukey, colliding_runtime_keys)| async move {
          let mut hashes = RuntimeSpecMap::new();
          let mut hashes_by_colliding_runtime = HashMap::default();
          let module = mg
            .module_by_identifier(&module_identifier)
            .expect("should have module");
          let mut reusable = None;
          let mut can_reuse_hash =
            || *reusable.get_or_insert_with(|| module.can_reuse_runtime_hash(compilation));
          for runtime in chunk_graph.get_module_runtimes_iter(module_identifier, chunk_by_ukey) {
            let key = get_runtime_key(runtime);
            let hash = if colliding_runtime_keys.contains(key) {
              let cached: &mut Vec<(&RuntimeSpec, RspackHashDigest)> =
                hashes_by_colliding_runtime.entry(key).or_default();
              match cached
                .iter()
                .find(|(previous, _)| (*previous).deref() == runtime.deref())
              {
                Some((_, hash)) if can_reuse_hash() => hash.clone(),
                Some(_) => module.get_runtime_hash(compilation, Some(runtime)).await?,
                None => {
                  let hash = module.get_runtime_hash(compilation, Some(runtime)).await?;
                  cached.push((runtime, hash.clone()));
                  hash
                }
              }
            } else {
              if hashes.get(runtime).is_some() && can_reuse_hash() {
                continue;
              }
              module.get_runtime_hash(compilation, Some(runtime)).await?
            };
            hashes.set(runtime.clone(), hash);
          }
          Ok((module_identifier, hashes))
        },
      );
    }
  })
  .await
  .into_iter()
  .map(|r| r.to_rspack_result())
  .collect::<Result<Vec<_>>>()?;

  for result in results {
    let (module, hashes) = result?;
    if ChunkGraph::set_module_hashes(compilation, module, hashes)
      && let Some(mut mutations) = compilation.incremental.mutations_write()
    {
      mutations.add(Mutation::ModuleSetHashes { module });
    }
  }
  Ok(())
}
