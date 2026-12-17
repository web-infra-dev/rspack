use std::sync::Arc;

use dashmap::mapref::entry::Entry;
use rspack_error::Diagnostic;
use rspack_sources::BoxSource;

use super::{TaskContext, add::AddTask, build::BuildTask, context::SharedTaskContext};
use crate::{
  BoxModule, Context, DependencyRef, FactorizeInfo, ImportPhase, ModuleFactory,
  ModuleFactoryCreateData, ModuleIdentifier, ModuleLayer, NormalModule, Resolve,
  dependency::DependencyType,
  utils::task_loop::{Task, TaskResult, TaskType},
};

#[derive(Debug)]
pub struct FactorizeTask {
  pub(crate) shared: Arc<SharedTaskContext>,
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
  async fn background_run(
    mut self: Box<Self>,
    children: &mut Vec<Box<dyn Task<TaskContext>>>,
  ) -> TaskResult<TaskContext> {
    // Error and result are not mutually exclusive in webpack module factorization.
    // Rspack puts results that need to be shared in both error and ok in [ModuleFactoryCreateData].
    let mut create_data = ModuleFactoryCreateData::new(
      self.shared.build_context.clone(),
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

    let outcome = match module {
      None => Outcome::Unresolved,
      Some(module)
        if skip_side_effect_free_esm_import_side_effect_dependencies(
          &module,
          &create_data.dependencies,
        ) =>
      {
        Outcome::Skipped
      }
      Some(module) => {
        if let Some(issuers) = &self.shared.build_issuers
          && module.is::<NormalModule>()
        {
          let id = module.identifier();
          // A competing edge may reach the graph writer first. All edges
          // carry the issuer that actually started this module's build.
          let issuer = match issuers.entry(id) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(entry) => {
              entry.insert(self.original_module_identifier);
              children.push(Box::new(BuildTask {
                shared: self.shared.clone(),
                module,
                force_build: false,
              }));
              self.original_module_identifier
            }
          };
          Outcome::Dispatched { id, issuer }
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
    Ok(vec![Box::new(FactorizeResultTask {
      original_module_identifier: self.original_module_identifier,
      outcome,
      dependencies: create_data.dependencies,
      factorize_info,
      from_unlazy: self.from_unlazy,
    })])
  }
}

#[derive(Debug)]
enum Outcome {
  Unresolved,
  Skipped,
  Module(BoxModule),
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
    let (module_identifier, module, issuer) = match outcome {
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
