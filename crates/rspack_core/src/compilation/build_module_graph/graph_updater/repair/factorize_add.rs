use std::sync::Arc;

use rspack_error::{Diagnostic, Result};
use rspack_sources::BoxSource;

use super::{TaskContext, build::BuildTask, lazy::process_unlazy_dependencies};
use crate::{
  BuildContext, Context, DependencyRef, FactorizeInfo, ImportPhase, ModuleFactory,
  ModuleFactoryCreateData, ModuleFactoryResult, ModuleIdentifier, ModuleLayer, Resolve,
  compilation::build_module_graph::ForwardedIdSet,
  dependency::DependencyType,
  module_graph::{ModuleGraph, ModuleGraphModule},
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
}

#[async_trait::async_trait]
impl Task<TaskContext> for FactorizeTask {
  fn get_task_type(&self) -> TaskType {
    TaskType::Background
  }
  async fn background_run(mut self: Box<Self>) -> TaskResult<TaskContext> {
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
    Ok(vec![Box::new(FactorizeAddTask {
      build_context: create_data.build_context,
      original_module_identifier: self.original_module_identifier,
      factory_result,
      dependencies: create_data.dependencies,
      factorize_info,
      from_unlazy: self.from_unlazy,
    })])
  }
}

/// Applies the factory result on the main task loop and adds or reuses the module.
/// This combines the former `FactorizeResultTask` and `AddTask`.
#[derive(Debug)]
pub struct FactorizeAddTask {
  build_context: Arc<BuildContext>,
  pub original_module_identifier: Option<ModuleIdentifier>,
  /// Result will be available if [crate::ModuleFactory::create] returns `Ok`.
  factory_result: Option<ModuleFactoryResult>,
  pub dependencies: Vec<DependencyRef>,
  factorize_info: FactorizeInfo,
  from_unlazy: bool,
}

pub enum FactorizeAddResult {
  NoModule,
  Resolved {
    module_identifier: ModuleIdentifier,
    tasks: Vec<Box<dyn Task<TaskContext>>>,
  },
}

impl FactorizeAddTask {
  pub fn apply(self, context: &mut TaskContext) -> Result<FactorizeAddResult> {
    let Self {
      build_context,
      original_module_identifier,
      factory_result,
      dependencies,
      factorize_info,
      from_unlazy,
    } = self;

    // ================ Factorize Result Task ==================

    // Record factorization and clear any previous deferral for these dependencies.
    let artifact = &mut context.artifact;
    artifact.record_factorization(factorize_info);
    let module_graph = &mut artifact.module_graph;

    for dep in &dependencies {
      // Some dependencies do not come from the process_dependencies task,
      // so add all dependencies here.
      artifact.affected_dependencies.mark_as_add(dep.id());
      // Clear any previous deferral before the failure path returns; otherwise
      // code generation would suppress the runtime error for a now-missing target.
      module_graph.remove_lazy_dependency(dep.id());
    }

    // Keep dependency references for failed, deferred, and ignored modules.
    let Some(factory_result) = factory_result else {
      let dep = &dependencies[0];
      tracing::trace!("Module created with failure, but without bailout: {dep:?}");
      // sync dependencies to mg
      for dep in dependencies {
        module_graph.add_dependency_ref(dep)
      }
      return Ok(FactorizeAddResult::NoModule);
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
      return Ok(FactorizeAddResult::NoModule);
    }

    let Some(module) = factory_result.module else {
      let dep = &dependencies[0];
      tracing::trace!("Module ignored: {dep:?}");
      // sync dependencies to mg
      for dep in dependencies {
        module_graph.add_dependency_ref(dep)
      }
      return Ok(FactorizeAddResult::NoModule);
    };

    let module_identifier = module.identifier();
    tracing::trace!("Module created: {}", &module_identifier);

    // ================ Add Task ==================

    // Resolve self-references against the issuer.
    if module.as_self_module().is_some() {
      let issuer = original_module_identifier.expect("self module should have issuer");
      set_resolved_module(
        module_graph,
        original_module_identifier,
        dependencies,
        issuer,
      )?;
      return Ok(FactorizeAddResult::Resolved {
        module_identifier,
        tasks: vec![],
      });
    }

    // Reuse modules already registered by another dependency and forward lazy dependencies.
    let forwarded_ids = ForwardedIdSet::from_dependencies(&dependencies);
    if module_graph
      .module_graph_module_by_identifier(&module_identifier)
      .is_some()
    {
      set_resolved_module(
        module_graph,
        original_module_identifier,
        dependencies,
        module_identifier,
      )?;
      if from_unlazy {
        artifact.affected_modules.mark_as_add(&module_identifier);
      }

      let mut tasks: Vec<Box<dyn Task<TaskContext>>> = vec![];
      if module_graph
        .module_by_identifier(&module_identifier)
        .is_some()
      {
        if artifact
          .module_to_lazy_make
          .has_lazy_dependencies(&module_identifier)
          && !forwarded_ids.is_empty()
          && let Some(task) = process_unlazy_dependencies(
            &artifact.module_to_lazy_make,
            module_graph,
            forwarded_ids,
            module_identifier,
          )
        {
          tasks.push(Box::new(task));
        }
      } else {
        artifact
          .module_to_lazy_make
          .pending_forwarded_ids(module_identifier)
          .append(forwarded_ids);
      }

      return Ok(FactorizeAddResult::Resolved {
        module_identifier,
        tasks,
      });
    }

    // Register a new module and schedule its build.
    let mut module_graph_module = ModuleGraphModule::new(module_identifier);
    module_graph_module.set_issuer_if_unset(original_module_identifier);
    module_graph.add_module_graph_module(module_graph_module);
    context
      .exports_info_artifact
      .new_exports_info(module_identifier);
    set_resolved_module(
      module_graph,
      original_module_identifier,
      dependencies,
      module_identifier,
    )?;
    tracing::trace!("Module added: {module_identifier}");
    artifact.affected_modules.mark_as_add(&module_identifier);

    Ok(FactorizeAddResult::Resolved {
      module_identifier,
      tasks: vec![Box::new(BuildTask {
        build_context,
        module,
        forwarded_ids,
        module_build_cache: context.module_build_cache.clone(),
        force_build: context.force_build_modules.contains(&module_identifier),
      })],
    })
  }
}

fn set_resolved_module(
  module_graph: &mut ModuleGraph,
  original_module_identifier: Option<ModuleIdentifier>,
  dependencies: Vec<DependencyRef>,
  module_identifier: ModuleIdentifier,
) -> Result<()> {
  for dependency in dependencies {
    module_graph.set_resolved_module(
      original_module_identifier,
      *dependency.id(),
      module_identifier,
    )?;
    module_graph.add_dependency_ref(dependency);
  }
  Ok(())
}

#[async_trait::async_trait]
impl Task<TaskContext> for FactorizeAddTask {
  fn get_task_type(&self) -> TaskType {
    TaskType::Main
  }

  async fn main_run(self: Box<Self>, context: &mut TaskContext) -> TaskResult<TaskContext> {
    Ok(match self.apply(context)? {
      FactorizeAddResult::NoModule => vec![],
      FactorizeAddResult::Resolved { tasks, .. } => tasks,
    })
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
