use async_trait::async_trait;
use rayon::prelude::*;
use rspack_sources::{RawStringSource, SourceExt};
use rustc_hash::{FxHashMap, FxHashSet};

use super::*;
use crate::{
  ChunkMap, ChunkSet, CodeGenerationRuntimeRequirementsWrite, RuntimeModuleBridge,
  RuntimeModuleSourceKind, RuntimeProxyMetadata, RuntimeTemplateRenderMode,
  compilation::pass::PassExt, logger::Logger, runtime_globals::BOOTSTRAP_RUNTIME_CONTEXT_GLOBALS,
  runtime_mode::RuntimeMode as ExperimentRuntimeMode,
  runtime_module_bridge::classify_runtime_module_source,
};

pub struct RuntimeRequirementsPass;

#[async_trait]
impl PassExt for RuntimeRequirementsPass {
  fn name(&self) -> &'static str {
    "runtime requirements"
  }

  fn incremental_passes(&self) -> IncrementalPasses {
    IncrementalPasses::MODULES_RUNTIME_REQUIREMENTS | IncrementalPasses::CHUNKS_RUNTIME_REQUIREMENTS
  }

  async fn run_pass(&self, compilation: &mut Compilation) -> Result<()> {
    runtime_requirements_pass_impl(compilation).await
  }
}

async fn runtime_requirements_pass_impl(compilation: &mut Compilation) -> Result<()> {
  let plugin_driver = compilation.plugin_driver.clone();
  let process_runtime_requirements_modules = if let Some(mutations) = compilation
    .incremental
    .mutations_read(IncrementalPasses::MODULES_RUNTIME_REQUIREMENTS)
    && !compilation.cgm_runtime_requirements_artifact.is_empty()
  {
    let revoked_modules = mutations.iter().filter_map(|mutation| match mutation {
      Mutation::ModuleRemove { module } => Some(*module),
      _ => None,
    });
    for revoked_module in revoked_modules {
      compilation
        .cgm_runtime_requirements_artifact
        .remove(&revoked_module);
    }
    let modules: IdentifierSet = mutations
      .iter()
      .filter_map(|mutation| match mutation {
        Mutation::ModuleSetHashes { module } => Some(*module),
        _ => None,
      })
      .collect();
    let logger = compilation.get_logger("rspack.incremental.modulesRuntimeRequirements");
    logger.log(format!(
      "{} modules are affected, {} in total",
      modules.len(),
      compilation.get_module_graph().modules_len()
    ));
    modules
  } else {
    compilation.cgm_runtime_requirements_artifact =
      CgmRuntimeRequirementsArtifact::default().into();
    compilation
      .get_module_graph()
      .modules_keys()
      .copied()
      .collect()
  };
  process_modules_runtime_requirements(
    compilation,
    process_runtime_requirements_modules,
    plugin_driver.clone(),
  )
  .await?;
  let runtime_chunks = compilation.get_chunk_graph_entries().collect();

  // Check if CHUNKS_RUNTIME_REQUIREMENTS pass is disabled, and clear artifact if needed
  if !compilation
    .incremental
    .passes_enabled(IncrementalPasses::CHUNKS_RUNTIME_REQUIREMENTS)
  {
    compilation.cgc_runtime_requirements_artifact.clear();
  }

  let owner = &compilation.build_chunk_graph_artifact.chunk_graph.chunks;
  let mut process_runtime_requirements_chunks = ChunkSet::with_capacity(owner.slot_count());
  if let Some(mutations) = compilation
    .incremental
    .mutations_read(IncrementalPasses::CHUNKS_RUNTIME_REQUIREMENTS)
    && !compilation.cgc_runtime_requirements_artifact.is_empty()
  {
    let removed_chunks = mutations.iter().filter_map(|mutation| match mutation {
      Mutation::ChunkRemove { chunk } => Some(chunk),
      _ => None,
    });
    for removed_chunk in removed_chunks {
      compilation
        .cgc_runtime_requirements_artifact
        .remove(removed_chunk);
    }
    let affected_chunks = mutations.get_affected_chunks_with_chunk_graph(compilation);
    for affected_chunk in &affected_chunks {
      compilation
        .cgc_runtime_requirements_artifact
        .remove(affected_chunk);
    }
    for runtime_chunk in &runtime_chunks {
      compilation
        .cgc_runtime_requirements_artifact
        .remove(runtime_chunk);
    }
    compilation
      .cgc_runtime_requirements_artifact
      .retain(|chunk, _| {
        compilation
          .build_chunk_graph_artifact
          .chunk_graph
          .chunks
          .contains(chunk)
      });
    let logger = compilation.get_logger("rspack.incremental.chunksRuntimeRequirements");
    logger.log(format!(
      "{} chunks are affected, {} in total",
      affected_chunks.len(),
      compilation
        .build_chunk_graph_artifact
        .chunk_graph
        .chunks
        .len()
    ));
    for key in affected_chunks
      .into_iter()
      .filter(|key| owner.contains(key))
    {
      process_runtime_requirements_chunks.insert(owner, key);
    }
  } else {
    for key in owner.keys() {
      process_runtime_requirements_chunks.insert(owner, *key);
    }
  }
  process_chunks_runtime_requirements(
    compilation,
    process_runtime_requirements_chunks,
    runtime_chunks,
    plugin_driver.clone(),
  )
  .await?;
  Ok(())
}

macro_rules! process_runtime_requirement_hook_macro {
  ($name: ident, $s: ty, $c: ty) => {
    async fn $name<C: ?Sized>(
      compilation: $s,
      requirements: &mut RuntimeGlobals,
      context: &mut C,
      mut call_hook: impl for<'a> FnMut(
        $c,
        &'a RuntimeGlobals,
        &'a RuntimeGlobals,
        &'a mut RuntimeGlobals,
        &'a mut C,
      ) -> BoxFuture<'a, Result<()>>,
    ) -> Result<()> {
      let mut runtime_requirements_mut = *requirements;
      let mut runtime_requirements;

      loop {
        runtime_requirements = runtime_requirements_mut;
        runtime_requirements_mut = RuntimeGlobals::default();
        // runtime_requirements: rt_requirements of last time
        // runtime_requirements_mut: changed rt_requirements
        // requirements: all rt_requirements
        call_hook(
          compilation,
          requirements,
          &runtime_requirements,
          &mut runtime_requirements_mut,
          context,
        )
        .await?;

        // check if we have changes to runtime_requirements
        runtime_requirements_mut =
          runtime_requirements_mut.difference(requirements.intersection(runtime_requirements_mut));
        if runtime_requirements_mut.is_empty() {
          break;
        } else {
          requirements.insert(runtime_requirements_mut);
        }
      }
      Ok(())
    }
  };
}

#[instrument("Compilation:process_modules_runtime_requirements", skip_all)]
pub async fn process_modules_runtime_requirements(
  compilation: &mut Compilation,
  modules: IdentifierSet,
  plugin_driver: SharedPluginDriver,
) -> Result<()> {
  let logger = compilation.get_logger("rspack.Compilation");
  let start = logger.time("runtime requirements.modules");

  let compilation_ref = &*compilation;
  let module_results = rspack_parallel::scope::<_, Result<_>>(|token| {
    modules
      .into_iter()
      .filter(|module| {
        compilation
          .build_chunk_graph_artifact
          .chunk_graph
          .get_number_of_module_chunks(*module)
          > 0
      })
      .for_each(|module| {
        let s = unsafe { token.used((compilation_ref, &plugin_driver)) };
        s.spawn(move |(compilation, plugin_driver)| async move {
          let mut map = RuntimeSpecMap::new();
          let runtimes = compilation
            .build_chunk_graph_artifact
            .chunk_graph
            .get_module_runtimes_iter(module);
          for runtime in runtimes {
            let runtime_requirements = compilation
              .process_runtime_requirements_cache_artifact
              .use_cache(module, runtime, compilation, || async {
                let mut runtime_requirements = compilation
                  .code_generation_results
                  .get_runtime_requirements(&module, Some(runtime));

                plugin_driver
                  .compilation_hooks
                  .additional_module_runtime_requirements
                  .call(compilation, &module, &mut runtime_requirements)
                  .await
                  .map_err(|e| {
                    e.wrap_err(
                      "caused by plugins in Compilation.hooks.additionalModuleRuntimeRequirements",
                    )
                  })?;

                process_runtime_requirement_hook(
                  compilation,
                  &mut runtime_requirements,
                  &mut (),
                  {
                    let plugin_driver = plugin_driver.clone();
                    move |compilation,
                          all_runtime_requirements,
                          runtime_requirements,
                          runtime_requirements_mut,
                          _| {
                      Box::pin({
                        let plugin_driver = plugin_driver.clone();
                        async move {
                          plugin_driver
                            .compilation_hooks
                            .runtime_requirement_in_module
                            .call(
                              compilation,
                              &module,
                              all_runtime_requirements,
                              runtime_requirements,
                              runtime_requirements_mut,
                            )
                            .await
                            .map_err(|e| {
                              e.wrap_err(
                                "caused by plugins in Compilation.hooks.runtimeRequirementInModule",
                              )
                            })?;
                          Ok(())
                        }
                      })
                    }
                  },
                )
                .await?;
                Ok(runtime_requirements)
              })
              .await?;
            map.set(runtime.clone(), runtime_requirements);
          }
          Ok((module, map))
        });
      });
  })
  .await
  .into_iter()
  .map(|r| r.to_rspack_result())
  .collect::<Result<Vec<_>>>()?;

  for entry in module_results {
    let (module, map) = entry?;
    ChunkGraph::set_module_runtime_requirements(compilation, module, map);
  }
  logger.time_end(start);
  Ok(())
}

// Keep the once-per-pass future out of each caller's (also large) compilation state machine.
pub fn process_chunks_runtime_requirements(
  compilation: &mut Compilation,
  chunks: ChunkSet,
  entries: FxHashSet<ChunkUkey>,
  plugin_driver: SharedPluginDriver,
) -> futures::future::BoxFuture<'_, Result<()>> {
  Box::pin(process_chunks_runtime_requirements_impl(
    compilation,
    chunks,
    entries,
    plugin_driver,
  ))
}

#[instrument(name = "Compilation:process_chunks_runtime_requirements", target=TRACING_BENCH_TARGET skip_all)]
async fn process_chunks_runtime_requirements_impl(
  compilation: &mut Compilation,
  chunks: ChunkSet,
  entries: FxHashSet<ChunkUkey>,
  plugin_driver: SharedPluginDriver,
) -> Result<()> {
  let logger = compilation.get_logger("rspack.Compilation");
  let start = logger.time("runtime requirements.chunks");
  let owner = &compilation.build_chunk_graph_artifact.chunk_graph.chunks;
  let mut chunk_requirements = ChunkMap::with_capacity(owner.slot_count());
  for key in chunks.into_keys().chain(entries.iter().copied()) {
    chunk_requirements.insert(owner, key, RuntimeGlobals::default());
  }
  // Each current Chunk is computed once, even if it is in both input sets.
  chunk_requirements
    .par_iter_mut()
    .for_each(|(chunk_ukey, set)| {
      let chunk = owner.expect_get(chunk_ukey);
      for mid in compilation
        .build_chunk_graph_artifact
        .chunk_graph
        .get_chunk_modules_identifier(chunk_ukey)
      {
        if let Some(requirements) =
          ChunkGraph::get_module_runtime_requirements(compilation, *mid, chunk.runtime())
        {
          set.insert(*requirements);
        }
      }
    });

  // Hook order must not depend on reusable slot indices or parallel scheduling.
  for (chunk_ukey, mut set) in chunk_requirements
    .into_entries()
    .sorted_unstable_by_key(|(key, _)| *key)
  {
    let mut additional_runtime_modules = Vec::new();
    plugin_driver
      .compilation_hooks
      .additional_chunk_runtime_requirements
      .call(
        compilation,
        &chunk_ukey,
        &mut set,
        &mut additional_runtime_modules,
      )
      .await
      .map_err(|e| {
        e.wrap_err("caused by plugins in Compilation.hooks.additionalChunkRuntimeRequirements")
      })?;

    for module in additional_runtime_modules {
      let runtime_requirements = module.runtime_requirements(compilation);
      set.extend(runtime_requirements.dependencies);
      compilation.add_runtime_module(&chunk_ukey, module)?;
    }

    let mut runtime_modules_to_add = Vec::new();
    process_runtime_requirement_hook_mut(compilation, &mut set, &mut runtime_modules_to_add, {
      let plugin_driver = plugin_driver.clone();
      move |compilation,
            all_runtime_requirements,
            runtime_requirements,
            runtime_requirements_mut,
            runtime_modules_to_add| {
        Box::pin({
          let plugin_driver = plugin_driver.clone();
          async move {
            plugin_driver
              .compilation_hooks
              .runtime_requirement_in_chunk
              .call(
                compilation,
                &chunk_ukey,
                all_runtime_requirements,
                runtime_requirements,
                runtime_requirements_mut,
                runtime_modules_to_add,
              )
              .await
              .map_err(|e| {
                e.wrap_err("caused by plugins in Compilation.hooks.runtimeRequirementInChunk")
              })?;
            for runtime_module in runtime_modules_to_add.iter() {
              let runtime_requirements = runtime_module.runtime_requirements(compilation);
              runtime_requirements_mut.extend(runtime_requirements.dependencies);
            }
            Ok(())
          }
        })
      }
    })
    .await?;

    if compilation.options.experiments.runtime_mode == ExperimentRuntimeMode::Rspack {
      set = set.with_require_scope();
    }

    for module in runtime_modules_to_add {
      compilation.add_runtime_module(&chunk_ukey, module)?;
    }

    ChunkGraph::set_chunk_runtime_requirements(compilation, chunk_ukey, set);
  }
  logger.time_end(start);

  let start = logger.time("runtime requirements.entries");
  let mut hook_exposed_requirements_by_entry = FxHashMap::default();
  for &entry_ukey in &entries {
    let mut all_runtime_requirements = RuntimeGlobals::default();
    let mut runtime_modules_to_add: Vec<(ChunkUkey, Box<dyn RuntimeModule>)> = Vec::new();

    let entry = compilation
      .build_chunk_graph_artifact
      .chunk_graph
      .chunks
      .expect_get(&entry_ukey);
    for chunk_ukey in entry
      .get_all_referenced_chunks(&compilation.build_chunk_graph_artifact.chunk_group_by_ukey)
      .iter()
    {
      let runtime_requirements =
        ChunkGraph::get_chunk_runtime_requirements(compilation, chunk_ukey);
      all_runtime_requirements.insert(*runtime_requirements);
    }

    let mut additional_runtime_modules = Vec::new();
    let runtime_requirements_before_additional_tree_hook = all_runtime_requirements;
    plugin_driver
      .compilation_hooks
      .additional_tree_runtime_requirements
      .call(
        compilation,
        &entry_ukey,
        &mut all_runtime_requirements,
        &mut additional_runtime_modules,
      )
      .await
      .map_err(|e| {
        e.wrap_err("caused by plugins in Compilation.hooks.additionalTreeRuntimeRequirements")
      })?;
    hook_exposed_requirements_by_entry.insert(
      entry_ukey,
      all_runtime_requirements.difference(runtime_requirements_before_additional_tree_hook),
    );
    for module in additional_runtime_modules {
      let runtime_requirements = module.runtime_requirements(compilation);
      all_runtime_requirements.extend(runtime_requirements.dependencies);
      compilation.add_runtime_module(&entry_ukey, module)?;
    }

    // Inline process_runtime_requirement_hook logic for runtime_requirement_in_tree
    {
      let mut runtime_requirements_to_add = all_runtime_requirements;
      let mut runtime_requirements_added;
      loop {
        runtime_requirements_added = runtime_requirements_to_add;
        runtime_requirements_to_add = RuntimeGlobals::default();
        plugin_driver
          .compilation_hooks
          .runtime_requirement_in_tree
          .call(
            compilation,
            &entry_ukey,
            &all_runtime_requirements,
            &runtime_requirements_added,
            &mut runtime_requirements_to_add,
            &mut runtime_modules_to_add,
          )
          .await
          .map_err(|e| {
            e.wrap_err("caused by plugins in Compilation.hooks.runtimeRequirementInTree")
          })?;

        for runtime_module in runtime_modules_to_add.iter() {
          let runtime_requirements = runtime_module.1.runtime_requirements(compilation);
          runtime_requirements_to_add.extend(runtime_requirements.dependencies);
        }
        runtime_requirements_to_add = runtime_requirements_to_add
          .difference(all_runtime_requirements.intersection(runtime_requirements_to_add));
        if runtime_requirements_to_add.is_empty() {
          break;
        } else {
          all_runtime_requirements.insert(runtime_requirements_to_add);
        }
      }
    }

    if compilation.options.experiments.runtime_mode == ExperimentRuntimeMode::Rspack {
      all_runtime_requirements = all_runtime_requirements.with_require_scope();
    }

    ChunkGraph::set_tree_runtime_requirements(compilation, entry_ukey, all_runtime_requirements);
    for (chunk_ukey, module) in runtime_modules_to_add {
      compilation.add_runtime_module(&chunk_ukey, module)?;
    }
  }

  // NOTE: webpack runs hooks.runtime_module in compilation.add_runtime_module
  // and overwrite the runtime_module.generate() to get new source in create_chunk_assets
  // this needs full runtime requirements, so run hooks.runtime_module after runtime_requirements_in_tree
  let mut runtime_modules = mem::take(&mut compilation.runtime_modules);
  let rspack_mode = compilation.options.experiments.runtime_mode == ExperimentRuntimeMode::Rspack;
  let modern_module =
    compilation.runtime_template.render_mode() == RuntimeTemplateRenderMode::RspackExport;
  let hook_chunks = if rspack_mode && !modern_module {
    compilation
      .build_chunk_graph_artifact
      .chunk_graph
      .chunks
      .keys()
      .copied()
      .collect::<Vec<_>>()
  } else {
    entries.iter().copied().collect()
  };
  for entry_ukey in &hook_chunks {
    let runtime_module_ids: Vec<_> = compilation
      .build_chunk_graph_artifact
      .chunk_graph
      .get_chunk_runtime_modules_iterable(entry_ukey)
      .copied()
      .collect();
    for runtime_module_id in runtime_module_ids {
      plugin_driver
        .compilation_hooks
        .runtime_module
        .call(
          compilation,
          &runtime_module_id,
          entry_ukey,
          &mut runtime_modules,
        )
        .await
        .map_err(|e| e.wrap_err("caused by plugins in Compilation.hooks.runtimeModule"))?;
    }
  }
  compilation.runtime_modules = runtime_modules;

  compilation.runtime_proxy_metadata_artifact.clear();
  if compilation.options.experiments.runtime_mode != ExperimentRuntimeMode::Rspack {
    logger.time_end(start);
    return Ok(());
  }

  let bridges = collect_runtime_module_bridges(compilation, &entries).await?;

  let metadata_chunk_ukeys = compilation
    .build_chunk_graph_artifact
    .chunk_graph
    .chunks
    .keys()
    .copied()
    .filter(|chunk_ukey| {
      let chunk = compilation
        .build_chunk_graph_artifact
        .chunk_graph
        .chunks
        .expect_get(chunk_ukey);
      bridges
        .get(chunk_ukey)
        .is_some_and(|b| b.intercepted_factories)
        || chunk.has_runtime(&compilation.build_chunk_graph_artifact.chunk_group_by_ukey)
        || compilation
          .build_chunk_graph_artifact
          .chunk_graph
          .has_chunk_runtime_modules(chunk_ukey)
    })
    .collect::<Vec<_>>();

  for chunk_ukey in metadata_chunk_ukeys {
    let chunk = compilation
      .build_chunk_graph_artifact
      .chunk_graph
      .chunks
      .expect_get(&chunk_ukey);
    let owns_runtime =
      chunk.has_runtime(&compilation.build_chunk_graph_artifact.chunk_group_by_ukey);
    let mut referenced_chunks = if owns_runtime {
      chunk.get_all_referenced_chunks(&compilation.build_chunk_graph_artifact.chunk_group_by_ukey)
    } else {
      Default::default()
    };
    referenced_chunks.insert(chunk_ukey);
    let mut metadata = RuntimeProxyMetadata {
      runtime_module_bridge: bridges.get(&chunk_ukey).copied().unwrap_or_default(),
      ..Default::default()
    };

    for referenced_chunk_ukey in referenced_chunks.iter() {
      let referenced_chunk = compilation
        .build_chunk_graph_artifact
        .chunk_graph
        .chunks
        .expect_get(referenced_chunk_ukey);
      for mid in compilation
        .build_chunk_graph_artifact
        .chunk_graph
        .get_chunk_modules_identifier(referenced_chunk_ukey)
      {
        if let Some(runtime_requirements) =
          ChunkGraph::get_module_runtime_requirements(compilation, *mid, referenced_chunk.runtime())
        {
          metadata
            .module_proxy_requirements
            .insert(*runtime_requirements);
        }
        if compilation
          .get_module_graph()
          .module_by_identifier(mid)
          .is_some()
          && let Some(write_requirements) = compilation
            .code_generation_results
            .get(mid, Some(referenced_chunk.runtime()))
            .data()
            .get::<CodeGenerationRuntimeRequirementsWrite>()
        {
          metadata
            .context_setter_fields
            .insert(write_requirements.runtime_requirements);
        }
      }

      for runtime_module_id in compilation
        .build_chunk_graph_artifact
        .chunk_graph
        .get_chunk_runtime_modules_iterable(referenced_chunk_ukey)
      {
        let runtime_module = compilation
          .runtime_modules
          .get(runtime_module_id)
          .expect("should have runtime module");
        let runtime_requirements = runtime_module.runtime_requirements(compilation);
        metadata
          .runtime_module_requirements
          .insert(runtime_requirements.dependencies);
        metadata
          .tree_runtime_requirements
          .insert(runtime_requirements.lexical_requirements());
        metadata
          .force_context_fields
          .insert(runtime_requirements.force_context);
      }
    }

    if owns_runtime {
      metadata
        .tree_runtime_requirements
        .insert(*ChunkGraph::get_tree_runtime_requirements(
          compilation,
          &chunk_ukey,
        ));
      if let Some(hook_exposed_requirements) = hook_exposed_requirements_by_entry.get(&chunk_ukey) {
        metadata
          .hook_exposed_requirements
          .insert(*hook_exposed_requirements);
      }
    } else {
      metadata
        .tree_runtime_requirements
        .insert(*ChunkGraph::get_chunk_runtime_requirements(
          compilation,
          &chunk_ukey,
        ));
    }
    if metadata.runtime_module_bridge.owner
      || metadata
        .tree_runtime_requirements
        .contains(RuntimeGlobals::HMR_DOWNLOAD_MANIFEST)
    {
      metadata
        .context_setter_fields
        .insert(metadata.tree_runtime_requirements);
      metadata
        .force_context_fields
        .insert(metadata.tree_runtime_requirements);
    }
    metadata.bootstrap_proxy_requirements.insert(
      metadata
        .tree_runtime_requirements
        .intersection(*BOOTSTRAP_RUNTIME_CONTEXT_GLOBALS),
    );

    compilation
      .runtime_proxy_metadata_artifact
      .insert(chunk_ukey, metadata);
  }

  logger.time_end(start);
  Ok(())
}

process_runtime_requirement_hook_macro!(
  process_runtime_requirement_hook,
  &Compilation,
  &'a Compilation
);
process_runtime_requirement_hook_macro!(
  process_runtime_requirement_hook_mut,
  &mut Compilation,
  &'a mut Compilation
);

/// Inspect the final hook source once, then share its classification with every attached chunk.
async fn collect_runtime_module_bridges(
  compilation: &mut Compilation,
  entries: &FxHashSet<ChunkUkey>,
) -> Result<FxHashMap<ChunkUkey, RuntimeModuleBridge>> {
  let graph = &compilation.build_chunk_graph_artifact;
  let modern_module =
    compilation.runtime_template.render_mode() == RuntimeTemplateRenderMode::RspackExport;
  let mut sources = Vec::new();
  let mut generated = Vec::new();
  for (&id, module) in &compilation.runtime_modules {
    if modern_module
      && !graph
        .chunk_graph
        .get_module_chunks(id)
        .iter()
        .any(|chunk| entries.contains(chunk))
    {
      continue;
    }
    if let Some(source) = module.get_custom_source() {
      sources.push((id, RawStringSource::from(source).boxed()));
    } else if let Some(source) = module.generated_source_for_bridge(compilation) {
      generated.push(async move {
        let source = source
          .await
          .map_err(|e| e.wrap_err(format!("in runtime module {id}")))?;
        Ok::<_, rspack_error::Error>((id, source))
      });
    }
  }
  sources.extend(futures::future::try_join_all(generated).await?);

  let source_kinds = sources
    .into_par_iter()
    .map(|(id, source)| {
      let kind = classify_runtime_module_source(&source.source().into_string_lossy())
        .map_err(|e| e.wrap_err(format!("in runtime module {id}")))?;
      Ok((id, kind))
    })
    .collect::<Result<Vec<_>>>()?;

  let mut bridges = FxHashMap::<ChunkUkey, RuntimeModuleBridge>::default();
  let mut needs_bridge = false;
  for (id, kind) in source_kinds {
    for chunk in graph.chunk_graph.get_module_chunks(id) {
      if modern_module && !entries.contains(chunk) {
        continue;
      }
      let bridge = bridges.entry(*chunk).or_default();
      bridge.source = bridge.source.max(kind);
      if kind == RuntimeModuleSourceKind::NeedsBridge {
        needs_bridge = true;
        compilation
          .cgc_runtime_requirements_artifact
          .entry(*chunk)
          .or_default()
          .insert(RuntimeGlobals::REQUIRE | RuntimeGlobals::REQUIRE_SCOPE);
      }
    }
  }
  for owner in entries {
    // Hot updates run against the bootstrap and factories already loaded by the page.
    let hmr = ChunkGraph::get_tree_runtime_requirements(compilation, owner).contains(
      RuntimeGlobals::HMR_DOWNLOAD_MANIFEST | RuntimeGlobals::HMR_DOWNLOAD_UPDATE_HANDLERS,
    );
    if !needs_bridge && !hmr {
      continue;
    }
    let mut chunks = graph
      .chunk_graph
      .chunks
      .expect_get(owner)
      .get_all_referenced_chunks(&graph.chunk_group_by_ukey);
    chunks.insert(*owner);
    if !hmr
      && !chunks.iter().any(|chunk| {
        bridges
          .get(chunk)
          .is_some_and(|b| b.source == RuntimeModuleSourceKind::NeedsBridge)
      })
    {
      continue;
    }
    // Expose the bootstrap's factory table and module cache as require.m and require.c.
    let requirements = compilation
      .cgc_runtime_requirements_artifact
      .entry(*owner)
      .or_default();
    requirements.insert(
      RuntimeGlobals::REQUIRE
        | RuntimeGlobals::REQUIRE_SCOPE
        | RuntimeGlobals::MODULE_FACTORIES
        | RuntimeGlobals::MODULE_CACHE,
    );
    bridges.entry(*owner).or_default().owner = true;
    if requirements.contains(RuntimeGlobals::INTERCEPT_MODULE_EXECUTION) {
      // The owner's interceptors can pass a replacement loader to factories in any of these chunks.
      for chunk in chunks {
        bridges.entry(chunk).or_default().intercepted_factories = true;
      }
    }
  }
  Ok(bridges)
}
