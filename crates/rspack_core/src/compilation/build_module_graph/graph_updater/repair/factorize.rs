use std::sync::Arc;

use rspack_error::{Diagnostic, Result};
use rspack_sources::BoxSource;

use super::{
  TaskContext,
  add::{AddTask, RegisterModuleOutcome, register_module_in_graph},
  build::{BuildResultTask, build_module},
  context::InlineBuildContext,
};
use crate::{
  BuildContext, Context, DependencyRef, FactorizeInfo, ImportPhase, ModuleFactory,
  ModuleFactoryCreateData, ModuleFactoryResult, ModuleIdentifier, ModuleLayer, Resolve,
  compilation::build_module_graph::ForwardedIdSet,
  dependency::DependencyType,
  module_graph::ModuleGraphModule,
  utils::task_loop::{Task, TaskResult, TaskType},
};

#[derive(Debug)]
pub struct FactorizeTask {
  pub build_context: Arc<BuildContext>,
  pub module_factory: Arc<dyn ModuleFactory>,
  pub original_module_identifier: Option<ModuleIdentifier>,
  pub original_module_source: Option<BoxSource>,
  pub original_module_context: Option<Box<Context>>,
  pub issuer: Option<Box<str>>,
  pub issuer_layer: Option<ModuleLayer>,
  pub dependencies: Vec<DependencyRef>,
  pub resolve_options: Option<Arc<Resolve>>,
  pub from_unlazy: bool,
  pub(crate) inline_build_context: Option<Arc<InlineBuildContext>>,
}

impl FactorizeTask {
  pub async fn run_one(self) -> TaskResult<TaskContext> {
    let inline_build_context = self.inline_build_context;
    // Error and result are not mutually exclusive in webpack module factorization.
    // Rspack puts results that need to be shared in both error and ok in [ModuleFactoryCreateData].
    let mut create_data = ModuleFactoryCreateData::new(
      self.build_context,
      self.resolve_options,
      self.original_module_context.as_deref(),
      self.dependencies,
      self.issuer,
      self.original_module_identifier,
      self.issuer_layer,
    );
    let factory_result = match self.module_factory.create(&mut create_data).await {
      Ok(result) => Some(result),
      Err(mut e) => {
        // Wrap source code if available
        if let Some(s) = self.original_module_source {
          let has_source_code = e.src.is_some();
          if !has_source_code {
            e.src = Some(s.source().into_string_lossy().into_owned().into());
          }
        }
        // Bail out if `options.bail` set to `true`,
        // which means 'Fail out on the first error instead of tolerating it.'
        if create_data.build_context.compiler_options.bail {
          return Err(e);
        }
        let mut diagnostic = Diagnostic::from(e);
        diagnostic.loc = create_data
          .dependencies
          .iter()
          .filter_map(|dependency| dependency.loc())
          .min();
        create_data.diagnostics.insert(0, diagnostic);
        None
      }
    };

    let factorize_info = FactorizeInfo::new(
      create_data.diagnostics,
      create_data
        .dependencies
        .iter()
        .map(|dep| *dep.id())
        .collect(),
      create_data.file_dependencies,
      create_data.context_dependencies,
      create_data.missing_dependencies,
    );

    let (outcome, build_result_task) = match inline_build_context {
      Some(inline_ctx) => {
        try_build_inline(
          &inline_ctx,
          &create_data.build_context,
          &create_data.dependencies,
          factory_result,
        )
        .await?
      }
      None => (FactorizeOutcome::Deferred(factory_result), None),
    };

    let mut tasks: Vec<Box<dyn Task<TaskContext>>> = vec![Box::new(FactorizeResultTask {
      build_context: create_data.build_context,
      original_module_identifier: self.original_module_identifier,
      outcome,
      dependencies: create_data.dependencies,
      factorize_info,
      from_unlazy: self.from_unlazy,
    })];
    if let Some(task) = build_result_task {
      tasks.push(task);
    }
    Ok(tasks)
  }
}

async fn try_build_inline(
  inline_ctx: &InlineBuildContext,
  build_context: &Arc<BuildContext>,
  dependencies: &[DependencyRef],
  factory_result: Option<ModuleFactoryResult>,
) -> Result<(FactorizeOutcome, Option<Box<dyn Task<TaskContext>>>)> {
  let Some(mut factory_result) = factory_result else {
    return Ok((FactorizeOutcome::Deferred(None), None));
  };

  let should_defer = factory_result.module.as_ref().is_none_or(|module| {
    module.as_self_module().is_some()
      || skip_side_effect_free_esm_import_side_effect_dependencies(module, dependencies)
  });
  if should_defer {
    return Ok((FactorizeOutcome::Deferred(Some(factory_result)), None));
  }

  let module = factory_result
    .module
    .take()
    .expect("checked module is Some");
  let module_identifier = module.identifier();

  if !inline_ctx.seen_modules.insert(module_identifier) {
    // Another worker already claimed this module; drop it on this worker thread.
    drop(module);
    return Ok((FactorizeOutcome::Deduplicated(module_identifier), None));
  }

  let plugin_driver = build_context.plugin_driver.clone();
  let forwarded_ids = ForwardedIdSet::from_dependencies(dependencies);
  let force_build = inline_ctx.force_build_modules.contains(&module_identifier);
  let build_result = build_module(
    build_context.clone(),
    module,
    inline_ctx.module_build_cache.as_ref(),
    force_build,
  )
  .await?;

  Ok((
    FactorizeOutcome::BuiltInline(module_identifier),
    Some(Box::new(BuildResultTask {
      build_result,
      plugin_driver,
      forwarded_ids,
    })),
  ))
}

#[async_trait::async_trait]
impl Task<TaskContext> for FactorizeTask {
  fn get_task_type(&self) -> TaskType {
    TaskType::Background
  }
  async fn background_run(self: Box<Self>) -> TaskResult<TaskContext> {
    (*self).run_one().await
  }
}

#[derive(Debug)]
pub enum FactorizeOutcome {
  /// Standard path: module was not built inline (failed, ignored, self-module,
  /// side-effect-skipped, or inline build is disabled).
  Deferred(Option<ModuleFactoryResult>),
  /// This worker claimed and built the module inline; a paired `BuildResultTask`
  /// carries its `forwarded_ids`.
  BuiltInline(ModuleIdentifier),
  /// Another worker already claimed this module; it was dropped on the worker thread.
  Deduplicated(ModuleIdentifier),
}

#[derive(Debug)]
pub struct FactorizeResultTask {
  pub build_context: Arc<BuildContext>,
  pub original_module_identifier: Option<ModuleIdentifier>,
  pub outcome: FactorizeOutcome,
  pub dependencies: Vec<DependencyRef>,
  pub factorize_info: FactorizeInfo,
  pub from_unlazy: bool,
}

#[async_trait::async_trait]
impl Task<TaskContext> for FactorizeResultTask {
  fn get_task_type(&self) -> TaskType {
    TaskType::Main
  }
  async fn main_run(self: Box<Self>, context: &mut TaskContext) -> TaskResult<TaskContext> {
    let FactorizeResultTask {
      build_context,
      original_module_identifier,
      outcome,
      dependencies,
      factorize_info,
      from_unlazy,
    } = *self;

    let artifact = &mut context.artifact;
    artifact.record_factorization(factorize_info);

    for dep in &dependencies {
      // Some dependencies do not come from the process_dependencies task,
      // so add all dependencies here.
      artifact.affected_dependencies.mark_as_add(dep.id());
      // Clear any previous deferral before the failure path returns; otherwise
      // code generation would suppress the runtime error for a now-missing target.
      artifact
        .get_module_graph_mut()
        .remove_lazy_dependency(dep.id());
    }

    match outcome {
      FactorizeOutcome::BuiltInline(module_identifier) => {
        register_module_in_graph(
          context,
          module_identifier,
          original_module_identifier,
          dependencies,
          from_unlazy,
          false,
        )?;
        Ok(vec![])
      }
      FactorizeOutcome::Deduplicated(module_identifier) => {
        match register_module_in_graph(
          context,
          module_identifier,
          original_module_identifier,
          dependencies,
          from_unlazy,
          true,
        )? {
          RegisterModuleOutcome::Existing(tasks) => Ok(tasks),
          RegisterModuleOutcome::Added { forwarded_ids } => {
            if !forwarded_ids.is_empty() {
              context
                .artifact
                .module_to_lazy_make
                .pending_forwarded_ids(module_identifier)
                .append(forwarded_ids);
            }
            Ok(vec![])
          }
        }
      }
      FactorizeOutcome::Deferred(factory_result) => {
        let module_graph = &mut context.artifact.module_graph;
        let Some(factory_result) = factory_result else {
          let dep = &dependencies[0];
          tracing::trace!("Module created with failure, but without bailout: {dep:?}");
          // sync dependencies to mg
          for dep in dependencies {
            module_graph.add_dependency_ref(dep)
          }
          return Ok(vec![]);
        };

        if let Some(module) = factory_result.module.as_ref()
          && skip_side_effect_free_esm_import_side_effect_dependencies(module, &dependencies)
        {
          let dep = &dependencies[0];
          tracing::trace!("Module make-skipped as side-effect-only import: {dep:?}");
          for dep in dependencies {
            module_graph.add_lazy_dependency(*dep.id());
            module_graph.add_dependency_ref(dep)
          }
          return Ok(vec![]);
        }

        let Some(module) = factory_result.module else {
          let dep = &dependencies[0];
          tracing::trace!("Module ignored: {dep:?}");
          // sync dependencies to mg
          for dep in dependencies {
            module_graph.add_dependency_ref(dep)
          }
          return Ok(vec![]);
        };

        let module_identifier = module.identifier();
        let mut mgm = ModuleGraphModule::new(module_identifier);
        mgm.set_issuer_if_unset(original_module_identifier);

        tracing::trace!("Module created: {}", &module_identifier);

        Ok(vec![Box::new(AddTask {
          build_context,
          original_module_identifier,
          module,
          module_graph_module: Box::new(mgm),
          dependencies,
          from_unlazy,
        })])
      }
    }
  }
}

fn skip_side_effect_free_esm_import_side_effect_dependencies(
  module: &crate::BoxModule,
  dependencies: &[DependencyRef],
) -> bool {
  module.as_normal_module().is_some()
    && module.factory_meta().and_then(|meta| meta.side_effect_free) == Some(true)
    && dependencies.iter().all(|dep| {
      dep.dependency_type() == &DependencyType::EsmImport
        && dep.get_phase() == ImportPhase::Evaluation
    })
}
