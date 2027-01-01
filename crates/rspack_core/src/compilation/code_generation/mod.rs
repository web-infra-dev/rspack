use std::borrow::Cow;

use async_trait::async_trait;

use super::*;
use crate::{
  CacheValue, CodeGenerationJob, ConcatenatedModule, Etag, ModuleCodeGenerationContext,
  MultiItemCache, cache::namespace, compilation::pass::PassExt, logger::Logger,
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
    let modules: IdentifierSet = mutations
      .iter()
      .filter_map(|mutation| match mutation {
        Mutation::ModuleSetHashes { module } => Some(*module),
        _ => None,
      })
      .collect();
    // Updated modules can lose runtimes too. Retire both sets in one batch.
    compilation
      .code_generation_results
      .remove_modules(revoked_modules.chain(modules.iter().copied()));
    tracing::debug!(target: incremental::TRACING_TARGET, passes = %IncrementalPasses::MODULES_CODEGEN, %mutations);
    let logger = compilation.get_logger("rspack.incremental.modulesCodegen");
    logger.log(format!(
      "{} modules are affected, {} in total",
      modules.len(),
      compilation.get_module_graph().modules_len()
    ));
    modules.into_iter().collect()
  } else {
    *compilation.code_generation_results =
      CodeGenerationResults::new(compilation.runtime_names.clone());
    compilation
      .get_module_graph()
      .modules_keys()
      .copied()
      .collect()
  };
  code_generation(compilation, code_generation_modules).await?;
  compilation.code_generation_results.shrink_runtimes();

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
pub async fn code_generation(
  compilation: &mut Compilation,
  mut no_codegen_dependencies_modules: Vec<ModuleIdentifier>,
) -> Result<()> {
  let module_graph = compilation.get_module_graph();
  let has_codegen_dependencies_modules = no_codegen_dependencies_modules
    .extract_if(.., |id| {
      !module_graph
        .module_by_identifier(id)
        .expect("should have module")
        .build_result()
        .code_generation_dependencies
        .is_empty()
    })
    .collect();

  code_generation_modules(compilation, no_codegen_dependencies_modules).await?;
  code_generation_modules(compilation, has_codegen_dependencies_modules).await
}

async fn code_generation_modules(
  compilation: &mut Compilation,
  modules: Vec<ModuleIdentifier>,
) -> Result<()> {
  let cache = compilation.get_cache(namespace::CODE_GENERATION);
  let chunk_graph = &compilation.build_chunk_graph_artifact.chunk_graph;
  let hashes = &compilation.cgm_hash_artifact;
  let module_graph = compilation.get_module_graph();
  let mut module_count = 0;
  let mut additional_runtime_count = 0;
  let mut jobs = Vec::new();
  let scope_hook = &compilation
    .plugin_driver
    .compilation_hooks
    .concatenation_scope;
  let has_scope_taps = !scope_hook.is_empty();
  let mut seen_runtimes = HashSet::default();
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
    module_count += 1;
    let first_hash = hashes
      .get(&module, first_runtime)
      .expect("should have cgm.hash in code generation");
    let first_job = CodeGenerationJob {
      module,
      hash: first_hash,
      runtime: first_runtime,
      additional_runtimes: Vec::new(),
      scope: if has_scope_taps {
        scope_hook.call(compilation, module).await?.map(Box::new)
      } else {
        None
      },
    };
    if runtimes.peek().is_none() {
      jobs.push(first_job);
      continue;
    }

    let mut map = HashMap::default();
    map.insert(first_hash, first_job);
    // Deduplicate runtimes per module by their bitmap, not by the joined display
    // key: `{a, b}` and `{a_b}` share the display key but are different runtimes.
    // The set's allocation is reused across modules.
    seen_runtimes.clear();
    seen_runtimes.insert(first_runtime.bits());
    for runtime in runtimes {
      // Taps can have side effects or fail even when the job is shared.
      let scope = if has_scope_taps {
        scope_hook.call(compilation, module).await?
      } else {
        None
      };
      if !seen_runtimes.insert(runtime.bits()) {
        continue;
      }
      let hash = hashes
        .get(&module, runtime)
        .expect("should have cgm.hash in code generation");
      if let Some(job) = map.get_mut(hash) {
        job.additional_runtimes.push(runtime);
        additional_runtime_count += 1;
      } else {
        map.insert(
          hash,
          CodeGenerationJob {
            module,
            hash,
            runtime,
            additional_runtimes: Vec::new(),
            scope: scope.map(Box::new),
          },
        );
      }
    }
    jobs.extend(map.into_values());
  }
  drop(seen_runtimes);

  // The worker result must be owned. Keep only the borrowed runtimes here so
  // we can drop the job queue before inserting results, without cloning bitmaps.
  let mut job_runtimes = Vec::with_capacity(jobs.len() + additional_runtime_count);
  let compilation_ref = &*compilation;
  let results = rspack_parallel::scope::<_, _>(|token| {
    jobs.into_iter().for_each(|job| {
      let start = job_runtimes.len();
      job_runtimes.push(job.runtime.bits());
      job_runtimes.extend(job.additional_runtimes.iter().map(|runtime| runtime.bits()));
      let range = start..job_runtimes.len();
      // SAFETY: await immediately and trust caller to poll future entirely
      let s = unsafe { token.used((compilation_ref, &module_graph, cache.as_ref(), job)) };

      s.spawn(move |(this, module_graph, cache, job)| async move {
        let options = &this.options;

        let module = module_graph
          .module_by_identifier(&job.module)
          .expect("should have module");
        let generator = async {
          let mut runtime_template = this.runtime_template.create_module_code_template();
          let mut code_generation_context = ModuleCodeGenerationContext {
            compilation: this,
            runtime: Some(job.runtime),
            concatenation_scope: job.scope.map(|scope| *scope),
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
              job.hash,
              &options.output,
              &this.runtime_names,
            );
          } else {
            codegen_result_builder.set_hash(&options.output, &this.runtime_names);
          }
          Ok(codegen_result_builder.build())
        };
        let mut code_generated = true;
        let runtimes = std::iter::once(job.runtime).chain(job.additional_runtimes.iter().copied());
        let codegen_res: Result<CodeGenerationResult> = if let Some(cache) = cache {
          let etag = Etag::from(job.hash.encoded());
          let items = MultiItemCache::new(runtimes.map(|runtime| {
            cache.get_item_cache_with_suffix(
              job.module.as_str(),
              runtime.identity_key(&this.runtime_names).as_ref(),
              Some(etag.clone()),
            )
          }));
          if let Some(cached) = items.get::<CodeGenerationResult>() {
            cache.record_reuse();
            code_generated = false;
            Ok((*cached).clone())
          } else {
            generator
              .await
              .inspect(|result| items.store(CacheValue::new(result.clone())))
          }
        } else {
          generator.await
        };

        (job.module, range, codegen_res, code_generated)
      })
    })
  })
  .await;
  let results = results
    .into_iter()
    .map(|res| res.to_rspack_result())
    .collect::<Result<Vec<_>>>()?;

  compilation.code_generation_results.reserve(module_count);
  compilation.code_generated_modules.reserve(
    results
      .iter()
      .filter(|(_, _, _, code_generated)| *code_generated)
      .count(),
  );
  let mut diagnostics = Vec::new();
  for (module, range, codegen_res, code_generated) in results {
    let codegen_res = match codegen_res {
      Ok(codegen_res) => codegen_res,
      Err(err) => {
        let mut diagnostic = Diagnostic::from(err);
        diagnostic.module_identifier = Some(module);
        diagnostics.push(diagnostic);
        let mut codegen_result_builder = CodeGenerationResultBuilder::default();
        codegen_result_builder.set_hash(&compilation.options.output, &compilation.runtime_names);
        codegen_result_builder.build()
      }
    };
    let runtimes = job_runtimes[range].iter().copied().map(Cow::Borrowed);
    compilation
      .code_generation_results
      .insert_results(module, codegen_res, runtimes);
    if code_generated {
      compilation.code_generated_modules.insert(module);
    }
  }
  if !diagnostics.is_empty() {
    compilation.extend_diagnostics(diagnostics);
  }
  Ok(())
}
