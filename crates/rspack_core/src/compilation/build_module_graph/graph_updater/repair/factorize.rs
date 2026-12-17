use std::sync::Arc;

use rspack_error::{Diagnostic, error};

use super::{
  TaskContext,
  add::{AddTask, set_resolved_module},
  build::BuildTask,
  context::SharedTaskContext,
};
use crate::{
  BoxModule, DependencyRef, FactorizeInfo, ImportPhase, Module, ModuleFactoryCreateData,
  ModuleIdentifier, ModuleLayer, ModuleRef, NormalModule, Resolve,
  dependency::DependencyType,
  normal_module_factory::{Factorized, ModuleClaim},
  utils::task_loop::{BackgroundResult, Continuation, Task, TaskResult, TaskType},
};

#[derive(Debug)]
pub struct FactorizeTask {
  pub(crate) shared: Arc<SharedTaskContext>,
  pub parent: Option<ModuleRef>,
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
  async fn background_run(
    self: Box<Self>,
    next: &mut Continuation<TaskContext>,
  ) -> BackgroundResult<TaskContext> {
    let parent = self.parent.as_ref();
    let original_module_identifier = parent.map(|m| m.identifier());
    let normal_parent = parent.and_then(|m| m.downcast_ref::<NormalModule>());
    // Error and result are not mutually exclusive in webpack module factorization.
    // Rspack puts results that need to be shared in both error and ok in [ModuleFactoryCreateData].
    let mut create_data = ModuleFactoryCreateData::new(
      self.shared.build_context.clone(),
      self.resolve_options,
      parent.and_then(|m| m.get_context()),
      self.dependencies,
      normal_parent.and_then(|m| m.name_for_condition()),
      original_module_identifier,
      self.issuer_layer,
    );
    let dependency = &create_data.dependencies[0];
    let factory = self
      .shared
      .dependency_factories
      .get(dependency.dependency_type())
      .ok_or_else(|| {
        error!(
          "No module factory available for dependency type: {}, resourceIdentifier: {:?}",
          dependency.dependency_type(),
          dependency.resource_identifier()
        )
      })?;
    let result = if let Some(registry) = &self.shared.registry
      && let Some(normal) = factory.as_normal_module_factory()
    {
      normal
        .create_with_reuse(&mut create_data, Some(registry))
        .await
    } else {
      factory
        .create(&mut create_data)
        .await
        .map(|result| Factorized::Created(result.module))
    };
    let module = match result {
      Ok(result) => result,
      Err(mut e) => {
        if e.src.is_none()
          && let Some(source) = normal_parent.and_then(|m| m.build_result().source.as_ref())
        {
          e.src = Some(source.source().into_string_lossy().into_owned().into());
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
        Factorized::Created(None)
      }
    };

    let outcome = match module {
      Factorized::Resolved(id) => Outcome::Resolved(id),
      Factorized::Claimed(id, issuer) => Outcome::Dispatched { id, issuer },
      Factorized::Created(None) => Outcome::Unresolved,
      Factorized::Created(Some(module))
        if skip_side_effect_free_esm_import_side_effect_dependencies(
          &module,
          &create_data.dependencies,
        ) =>
      {
        Outcome::Skipped
      }
      Factorized::Created(Some(module)) => {
        if let Some(registry) = &self.shared.registry
          && module.is::<NormalModule>()
        {
          let id = module.identifier();
          match registry.claim(id, original_module_identifier) {
            ModuleClaim::New => {
              *next = Some(Box::new(BuildTask {
                shared: self.shared,
                module,
                force_build: false,
              }));
              Outcome::Dispatched {
                id,
                issuer: original_module_identifier,
              }
            }
            ModuleClaim::Claimed(issuer) => Outcome::Dispatched { id, issuer },
            ModuleClaim::Resolved => Outcome::Resolved(id),
          }
        } else {
          Outcome::Module(module)
        }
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
    Ok(Some(Box::new(FactorizeResultTask {
      original_module_identifier,
      outcome,
      dependencies: create_data.dependencies,
      factorize_info,
      from_unlazy: self.from_unlazy,
    })))
  }
}

#[derive(Debug)]
enum Outcome {
  Unresolved,
  Skipped,
  Module(BoxModule),
  Resolved(ModuleIdentifier),
  Dispatched {
    id: ModuleIdentifier,
    issuer: Option<ModuleIdentifier>,
  },
}

#[derive(Debug)]
pub struct FactorizeResultTask {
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
      original_module_identifier,
      outcome,
      dependencies,
      factorize_info,
      from_unlazy,
    } = *self;

    let artifact = &mut context.artifact;
    artifact.record_factorization(factorize_info);

    // Dependencies of a parent were marked when they were grouped. Only
    // entry dependencies go straight to the factory.
    if original_module_identifier.is_none() {
      for dep in &dependencies {
        artifact.affected_dependencies.mark_as_add(dep.id());
      }
    }
    // Reprocessing a deferred edge must clear it even when resolution fails.
    if from_unlazy || context.shared.registry.is_none() {
      for dep in &dependencies {
        artifact.module_graph.remove_lazy_dependency(dep.id());
      }
    }

    let module_graph = artifact.get_module_graph_mut();
    let (module_identifier, module, issuer) = match outcome {
      Outcome::Resolved(id) => {
        set_resolved_module(module_graph, original_module_identifier, dependencies, id)?;
        if from_unlazy {
          artifact.affected_modules.mark_as_add(&id);
        }
        return Ok(Vec::new());
      }
      Outcome::Module(module) => (
        module.identifier(),
        Some(module),
        original_module_identifier,
      ),
      Outcome::Dispatched { id, issuer } => (id, None, issuer),
      Outcome::Unresolved | Outcome::Skipped => {
        tracing::trace!("Module factorization {outcome:?}: {:?}", dependencies[0]);
        for dep in dependencies {
          if matches!(outcome, Outcome::Skipped) {
            module_graph.add_lazy_dependency(*dep.id());
          }
          module_graph.add_dependency_ref(dep);
        }
        return Ok(Vec::new());
      }
    };

    tracing::trace!("Module created: {}", &module_identifier);

    let add = AddTask {
      original_module_identifier,
      module,
      module_identifier,
      dependencies,
      from_unlazy,
    };
    if add.module.is_none() {
      // Only the edge needs to be merged. No separate scheduling step.
      add.run(context, issuer)
    } else {
      Ok(vec![Box::new(add)])
    }
  }
}

fn skip_side_effect_free_esm_import_side_effect_dependencies(
  module: &crate::BoxModule,
  dependencies: &[DependencyRef],
) -> bool {
  module.is::<NormalModule>()
    && module.factory_meta().and_then(|meta| meta.side_effect_free) == Some(true)
    && dependencies.iter().all(|dep| {
      dep.dependency_type() == &DependencyType::EsmImport
        && dep.get_phase() == ImportPhase::Evaluation
    })
}
