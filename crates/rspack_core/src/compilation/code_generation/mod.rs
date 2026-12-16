use async_trait::async_trait;

use super::*;
use crate::{
  CacheValue, ConcatenatedModule, Etag, ModuleCodeGenerationContext, MultiItemCache,
  cache::namespace, compilation::pass::PassExt, get_runtime_key, logger::Logger,
};

pub struct CodeGenerationPass;

#[async_trait]
impl PassExt for CodeGenerationPass {
  fn name(&self) -> &'static str {
    "code generation"
  }

  fn incremental_passes(&self) -> IncrementalPasses {
    IncrementalPasses::MODULES_CODEGEN
  }

  async fn run_pass(&self, compilation: &mut Compilation) -> Result<()> {
    code_generation_pass_impl(compilation).await
  }
}

async fn code_generation_pass_impl(compilation: &mut Compilation) -> Result<()> {
  let code_generation_modules = if let Some(mutations) = compilation
    .incremental
    .mutations_read(IncrementalPasses::MODULES_CODEGEN)
    && !compilation.code_generation_results.is_empty()
  {
    let revoked_modules = mutations.iter().filter_map(|mutation| match mutation {
      Mutation::ModuleRemove { module } => Some(*module),
      _ => None,
    });
    for revoked_module in revoked_modules {
      compilation.code_generation_results.remove(&revoked_module);
    }
    let modules: IdentifierSet = mutations
      .iter()
      .filter_map(|mutation| match mutation {
        Mutation::ModuleSetHashes { module } => Some(*module),
        _ => None,
      })
      .collect();
    // also cleanup for updated modules, for `insert(); insert();` the second insert() won't override the first insert() on code_generation_results
    for module in &modules {
      compilation.code_generation_results.remove(module);
    }
    tracing::debug!(target: incremental::TRACING_TARGET, passes = %IncrementalPasses::MODULES_CODEGEN, %mutations);
    let logger = compilation.get_logger("rspack.incremental.modulesCodegen");
    logger.log(format!(
      "{} modules are affected, {} in total",
      modules.len(),
      compilation.get_module_graph().modules_len()
    ));
    modules
  } else {
    *compilation.code_generation_results = Default::default();
    compilation
      .get_module_graph()
      .modules_keys()
      .copied()
      .collect()
  };
  code_generation(compilation, code_generation_modules).await?;

  let mut diagnostics = vec![];
  compilation
    .plugin_driver
    .clone()
    .compilation_hooks
    .after_code_generation
    .call(compilation, &mut diagnostics)
    .await
    .map_err(|e| e.wrap_err("caused by plugins in Compilation.hooks.afterCodeGeneration"))?;
  compilation.extend_diagnostics(diagnostics);

  Ok(())
}

#[instrument("Compilation:code_generation",target=TRACING_BENCH_TARGET, skip_all)]
pub async fn code_generation(compilation: &mut Compilation, modules: IdentifierSet) -> Result<()> {
  let module_graph = compilation.get_module_graph();
  let mut no_codegen_dependencies_modules = IdentifierSet::default();
  let mut has_codegen_dependencies_modules = IdentifierSet::default();
  for module_identifier in modules {
    let module = module_graph
      .module_by_identifier(&module_identifier)
      .expect("should have module");
    if module
      .build_result()
      .code_generation_dependencies
      .is_empty()
    {
      no_codegen_dependencies_modules.insert(module_identifier);
    } else {
      has_codegen_dependencies_modules.insert(module_identifier);
    }
  }

  code_generation_modules(compilation, no_codegen_dependencies_modules).await?;
  code_generation_modules(compilation, has_codegen_dependencies_modules).await
}

async fn code_generation_modules(
  compilation: &mut Compilation,
  modules: IdentifierSet,
) -> Result<()> {
  let cache = compilation.get_cache(namespace::CODE_GENERATION);
  let chunk_graph = &compilation.build_chunk_graph_artifact.chunk_graph;
  let module_graph = compilation.get_module_graph();
  let mut jobs = Vec::new();
  let concatenation_scope_is_empty = compilation
    .plugin_driver
    .compilation_hooks
    .concatenation_scope
    .is_empty();
  for module in modules {
    let mut runtimes = chunk_graph
      .get_module_runtimes_iter(
        module,
        &compilation.build_chunk_graph_artifact.chunk_by_ukey,
      )
      .peekable();
    let Some(first_runtime) = runtimes.next() else {
      continue;
    };
    let first_hash = ChunkGraph::get_module_hash(compilation, module, first_runtime)
      .expect("should have cgm.hash in code generation");
    if runtimes.peek().is_none() {
      let scope = if concatenation_scope_is_empty {
        None
      } else {
        compilation
          .plugin_driver
          .compilation_hooks
          .concatenation_scope
          .call(compilation, module)
          .await?
      };
      jobs.push(CodeGenerationJob {
        module,
        hash: first_hash.clone(),
        runtime: first_runtime.clone(),
        runtimes: vec![first_runtime.clone()],
        scope,
      });
      continue;
    }

    let mut map: HashMap<RspackHashDigest, CodeGenerationJob> = HashMap::default();
    let first_scope = if concatenation_scope_is_empty {
      None
    } else {
      compilation
        .plugin_driver
        .compilation_hooks
        .concatenation_scope
        .call(compilation, module)
        .await?
    };
    map.insert(
      first_hash.clone(),
      CodeGenerationJob {
        module,
        hash: first_hash.clone(),
        runtime: first_runtime.clone(),
        runtimes: vec![first_runtime.clone()],
        scope: first_scope,
      },
    );
    // Several chunks can share a runtime. Deduplicate by key before grouping
    // by hash to avoid scanning a growing job when many runtimes share its hash.
    let mut seen_runtimes = HashSet::default();
    seen_runtimes.insert(get_runtime_key(first_runtime));
    for runtime in runtimes {
      if !seen_runtimes.insert(get_runtime_key(runtime)) {
        continue;
      }
      let hash = ChunkGraph::get_module_hash(compilation, module, runtime)
        .expect("should have cgm.hash in code generation");
      if let Some(job) = map.get_mut(hash) {
        job.runtimes.push(runtime.clone());
      } else {
        let scope = if concatenation_scope_is_empty {
          None
        } else {
          compilation
            .plugin_driver
            .compilation_hooks
            .concatenation_scope
            .call(compilation, module)
            .await?
        };
        map.insert(
          hash.clone(),
          CodeGenerationJob {
            module,
            hash: hash.clone(),
            runtime: runtime.clone(),
            runtimes: vec![runtime.clone()],
            scope,
          },
        );
      }
    }
    jobs.extend(map.into_values());
  }

  let compilation_ref = &*compilation;
  let results = rspack_parallel::scope::<_, _>(|token| {
    jobs.into_iter().for_each(|job| {
      // SAFETY: await immediately and trust caller to poll future entirely
      let s = unsafe { token.used((compilation_ref, &module_graph, cache.as_ref(), job)) };

      s.spawn(|(this, module_graph, cache, job)| async move {
        let options = &this.options;

        let module = module_graph
          .module_by_identifier(&job.module)
          .expect("should have module");
        let generator = async {
          let mut runtime_template = this.runtime_template.create_module_code_template();
          let mut code_generation_context = ModuleCodeGenerationContext {
            compilation: this,
            runtime: Some(&job.runtime),
            concatenation_scope: job.scope.clone(),
            runtime_template: &mut runtime_template,
          };
          let mut codegen_result_builder =
            module.code_generation(&mut code_generation_context).await?;

          if let Some(scope) = code_generation_context.concatenation_scope.as_mut()
            && scope.is_codegen_data_collection_enabled()
          {
            codegen_result_builder
              .data_mut()
              .insert(scope.take_codegen_data_output());
          }
          drop(code_generation_context);

          codegen_result_builder
            .runtime_requirements_mut()
            .extend(*runtime_template.runtime_requirements());
          if module.is::<ConcatenatedModule>() {
            // Concatenated modules are special here: `job.hash` already
            // fingerprints the generated module bodies, so we only need
            // to fold in the remaining codegen metadata.
            codegen_result_builder.set_hash_for_concatenated_module(
              &job.hash,
              &options.output.hash_function,
              &options.output.hash_digest,
              &options.output.hash_salt,
            );
          } else {
            codegen_result_builder.set_hash(
              &options.output.hash_function,
              &options.output.hash_digest,
              &options.output.hash_salt,
            );
          }
          Ok(codegen_result_builder.build())
        };
        let codegen_res: Result<CodeGenerationResult> = if let Some(cache) = cache {
          let etag = Etag::from(job.hash.encoded());
          let items = MultiItemCache::new(job.runtimes.iter().map(|runtime| {
            cache.get_item_cache(
              &format!("{}|{}", job.module, get_runtime_key(runtime)),
              Some(etag.clone()),
            )
          }));
          if let Some(cached) = items.get::<CodeGenerationResult>() {
            cache.record_reuse();
            Ok((*cached).clone())
          } else {
            generator
              .await
              .inspect(|result| items.store(CacheValue::new(result.clone())))
          }
        } else {
          generator.await
        };

        (job.module, job.runtimes, codegen_res.map(Box::new))
      })
    })
  })
  .await;
  let results = results
    .into_iter()
    .map(|res| res.to_rspack_result())
    .collect::<Result<Vec<_>>>()?;

  for (module, runtimes, codegen_res) in results {
    let codegen_res = match codegen_res {
      Ok(codegen_res) => *codegen_res,
      Err(err) => {
        let mut diagnostic = Diagnostic::from(err);
        diagnostic.module_identifier = Some(module);
        compilation.push_diagnostic(diagnostic);
        let mut codegen_result_builder = CodeGenerationResultBuilder::default();
        codegen_result_builder.set_hash(
          &compilation.options.output.hash_function,
          &compilation.options.output.hash_digest,
          &compilation.options.output.hash_salt,
        );
        codegen_result_builder.build()
      }
    };
    compilation
      .code_generation_results
      .insert(module, codegen_res, runtimes);
    compilation.code_generated_modules.insert(module);
  }
  Ok(())
}
