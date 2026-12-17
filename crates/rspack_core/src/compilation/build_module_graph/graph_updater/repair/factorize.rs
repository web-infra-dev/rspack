use std::sync::Arc;

use rspack_error::Diagnostic;
use rspack_sources::BoxSource;

use super::{TaskContext, add::AddTask, build::BuildTask, context::WorkerBuilds};
use crate::{
  BoxModule, BuildContext, Context, DependencyRef, FactorizeInfo, ImportPhase, ModuleFactory,
  ModuleFactoryCreateData, ModuleIdentifier, ModuleLayer, NormalModule, Resolve,
  dependency::DependencyType,
  module_graph::ModuleGraphModule,
  utils::task_loop::{Task, TaskResult, TaskType},
};

#[derive(Debug)]
pub struct FactorizeTask {
  pub(crate) worker_builds: Option<Arc<WorkerBuilds>>,
  pub build_context: Arc<BuildContext>,
  pub module_factory: Arc<dyn ModuleFactory>,
  pub original_module_identifier: Option<ModuleIdentifier>,
  pub original_module_source: Option<BoxSource>,
  pub original_module_context: Option<Context>,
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
  async fn background_run(self: Box<Self>) -> TaskResult<TaskContext> {
    // Error and result are not mutually exclusive in webpack module factorization.
    // Rspack puts results that need to be shared in both error and ok in [ModuleFactoryCreateData].
    let mut create_data = ModuleFactoryCreateData::new(
      self.build_context,
      self.resolve_options,
      self.original_module_context.as_ref(),
      self.dependencies,
      self.issuer,
      self.original_module_identifier,
      self.issuer_layer,
    );
    let module = match self.module_factory.create(&mut create_data).await {
      Ok(result) => result.module,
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

    let (outcome, build) = Outcome::schedule(module, &create_data, self.worker_builds.as_deref());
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
    let result = Box::new(FactorizeResultTask {
      build_context: create_data.build_context,
      original_module_identifier: self.original_module_identifier,
      outcome,
      dependencies: create_data.dependencies,
      factorize_info,
      from_unlazy: self.from_unlazy,
    });
    // Publish every edge, including those whose build another worker claimed.
    Ok(match build {
      Some(build) => vec![result, Box::new(build)],
      None => vec![result],
    })
  }
}

#[derive(Debug)]
enum Outcome {
  Unresolved,
  Skipped,
  Scheduled(ModuleIdentifier),
  Module(BoxModule),
}

impl Outcome {
  fn schedule(
    module: Option<BoxModule>,
    data: &ModuleFactoryCreateData,
    workers: Option<&WorkerBuilds>,
  ) -> (Self, Option<BuildTask>) {
    let Some(module) = module else {
      return (Self::Unresolved, None);
    };
    if skip_side_effect_free_esm_import_side_effect_dependencies(&module, &data.dependencies) {
      return (Self::Skipped, None);
    }
    let Some(workers) = workers.filter(|_| module.is::<NormalModule>()) else {
      return (Self::Module(module), None);
    };

    // All factory hooks have run. Only the build is scheduled once per ID.
    let id = module.identifier();
    let build = workers.claimed.insert(id).then(|| BuildTask {
      build_context: data.build_context.clone(),
      module,
      module_build_cache: workers.cache.clone(),
      force_build: false,
    });
    (Self::Scheduled(id), build)
  }
}

#[derive(Debug)]
pub struct FactorizeResultTask {
  pub build_context: Arc<BuildContext>,
  pub original_module_identifier: Option<ModuleIdentifier>,
  outcome: Outcome,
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

    let module_graph = artifact.get_module_graph_mut();
    let (module_identifier, module) = match outcome {
      Outcome::Scheduled(id) => (id, None),
      Outcome::Module(module) => (module.identifier(), Some(module)),
      Outcome::Skipped | Outcome::Unresolved => {
        tracing::trace!("Module factorization {outcome:?}: {:?}", dependencies[0]);
        for dep in dependencies {
          if matches!(outcome, Outcome::Skipped) {
            module_graph.add_lazy_dependency(*dep.id());
          }
          module_graph.add_dependency_ref(dep);
        }
        return Ok(vec![]);
      }
    };
    let mut mgm = ModuleGraphModule::new(module_identifier);
    // The first incoming edge processed by the writer determines the issuer.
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

fn skip_side_effect_free_esm_import_side_effect_dependencies(
  module: &BoxModule,
  dependencies: &[DependencyRef],
) -> bool {
  module.is::<NormalModule>()
    && module.factory_meta().and_then(|meta| meta.side_effect_free) == Some(true)
    && dependencies.iter().all(|dep| {
      dep.dependency_type() == &DependencyType::EsmImport
        && dep.get_phase() == ImportPhase::Evaluation
    })
}
