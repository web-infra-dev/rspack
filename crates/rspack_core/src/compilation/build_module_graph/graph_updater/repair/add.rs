use std::sync::Arc;

use rspack_error::Result;

use super::{TaskContext, build::BuildTask, lazy::process_unlazy_dependencies};
use crate::{
  BoxModule, BuildContext, DependencyRef, ModuleIdentifier,
  compilation::build_module_graph::ForwardedIdSet,
  module_graph::{ModuleGraph, ModuleGraphModule},
  utils::task_loop::{Task, TaskResult, TaskType},
};

#[derive(Debug)]
pub struct AddTask {
  pub build_context: Arc<BuildContext>,
  pub original_module_identifier: Option<ModuleIdentifier>,
  pub module: BoxModule,
  pub module_graph_module: Box<ModuleGraphModule>,
  pub dependencies: Vec<DependencyRef>,
  pub from_unlazy: bool,
}

#[async_trait::async_trait]
impl Task<TaskContext> for AddTask {
  fn get_task_type(&self) -> TaskType {
    TaskType::Main
  }
  async fn main_run(self: Box<Self>, context: &mut TaskContext) -> TaskResult<TaskContext> {
    let Self {
      build_context,
      original_module_identifier,
      module,
      module_graph_module,
      dependencies,
      from_unlazy,
    } = *self;
    let module_identifier = module.identifier();

    // reuse module for self referenced module
    if module.as_self_module().is_some() {
      let issuer = module_graph_module
        .issuer()
        .identifier()
        .expect("self module should have issuer");

      set_resolved_module(
        &mut context.artifact.module_graph,
        original_module_identifier,
        dependencies,
        *issuer,
      )?;

      return Ok(vec![]);
    }

    match register_module_in_graph(
      context,
      module_identifier,
      original_module_identifier,
      dependencies,
      from_unlazy,
      true,
    )? {
      RegisterModuleOutcome::Existing(tasks) => Ok(tasks),
      RegisterModuleOutcome::Added { forwarded_ids } => Ok(vec![Box::new(BuildTask {
        build_context,
        module,
        forwarded_ids,
        module_build_cache: context.module_build_cache.clone(),
        force_build: context.force_build_modules.contains(&module_identifier),
      })]),
    }
  }
}

pub(super) enum RegisterModuleOutcome {
  /// Module was newly added to the module graph.
  Added { forwarded_ids: ForwardedIdSet },
  /// Module was already present in the module graph; may have produced an unlazy task.
  Existing(Vec<Box<dyn Task<TaskContext>>>),
}

pub(super) fn register_module_in_graph(
  context: &mut TaskContext,
  module_identifier: ModuleIdentifier,
  original_module_identifier: Option<ModuleIdentifier>,
  dependencies: Vec<DependencyRef>,
  from_unlazy: bool,
  forward_lazy_to_existing: bool,
) -> Result<RegisterModuleOutcome> {
  let forwarded_ids = ForwardedIdSet::from_dependencies(&dependencies);
  let artifact = &mut context.artifact;
  let module_graph = &mut artifact.module_graph;

  // reuse module if module is already added by other dependency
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
    if forward_lazy_to_existing {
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
      } else if !forwarded_ids.is_empty() {
        artifact
          .module_to_lazy_make
          .pending_forwarded_ids(module_identifier)
          .append(forwarded_ids);
      }
    }

    return Ok(RegisterModuleOutcome::Existing(tasks));
  }

  let mut mgm = ModuleGraphModule::new(module_identifier);
  mgm.set_issuer_if_unset(original_module_identifier);
  module_graph.add_module_graph_module(mgm);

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

  Ok(RegisterModuleOutcome::Added { forwarded_ids })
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
