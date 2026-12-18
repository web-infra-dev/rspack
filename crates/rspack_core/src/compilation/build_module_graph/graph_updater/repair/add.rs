use std::sync::Arc;

use rspack_error::Result;

use super::{TaskContext, build::BuildTask, lazy::process_unlazy_dependencies};
use crate::{
  BoxModule, BuildContext, DependencyRef, ModuleIdentifier, SelfModule,
  module_graph::{ModuleGraph, ModuleGraphModule},
  utils::task_loop::{Task, TaskResult, TaskType},
};

#[derive(Debug)]
pub struct AddTask {
  pub build_context: Arc<BuildContext>,
  pub original_module_identifier: Option<ModuleIdentifier>,
  pub module: BoxModule,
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
      dependencies,
      from_unlazy,
    } = *self;
    let module_identifier = module.identifier();

    // reuse module for self referenced module
    if module.is::<SelfModule>() {
      let issuer = original_module_identifier.expect("self module should have issuer");

      set_resolved_module(
        &mut context.artifact.module_graph,
        original_module_identifier,
        dependencies,
        issuer,
      )?;

      return Ok(vec![]);
    }

    // reuse module if module is already added by other dependency
    if context
      .artifact
      .module_graph
      .module_graph_module_by_identifier(&module_identifier)
      .is_some()
    {
      let built = context
        .artifact
        .module_graph
        .module_by_identifier(&module_identifier)
        .is_some();
      let requested_ids = if built {
        context
          .artifact
          .module_to_lazy_make
          .requested_forwarded_ids(
            module_identifier,
            &dependencies,
            &context.artifact.module_graph,
          )
      } else {
        context
          .artifact
          .module_to_lazy_make
          .record_pending_forwarded_ids(
            module_identifier,
            &dependencies,
            &context.artifact.module_graph,
          );
        None
      };

      set_resolved_module(
        &mut context.artifact.module_graph,
        original_module_identifier,
        dependencies,
        module_identifier,
      )?;

      let tasks = requested_ids.map_or_else(Vec::new, |forwarded_ids| {
        process_unlazy_dependencies(
          &mut context.artifact.module_to_lazy_make,
          &mut context.artifact.module_graph,
          module_identifier,
          forwarded_ids,
        )
      });

      if from_unlazy && built {
        context
          .artifact
          .affected_modules
          .mark_as_add(&module_identifier);
      }

      return Ok(tasks);
    }

    let mut module_graph_module = ModuleGraphModule::new(module_identifier);
    module_graph_module.set_issuer_if_unset(original_module_identifier);
    context
      .artifact
      .module_graph
      .add_module_graph_module(module_graph_module);

    context
      .exports_info_artifact
      .new_exports_info(module_identifier);

    context
      .artifact
      .module_to_lazy_make
      .record_pending_forwarded_ids(
        module_identifier,
        &dependencies,
        &context.artifact.module_graph,
      );

    set_resolved_module(
      &mut context.artifact.module_graph,
      original_module_identifier,
      dependencies,
      module_identifier,
    )?;

    tracing::trace!("Module added: {module_identifier}");

    Ok(vec![Box::new(BuildTask {
      build_context,
      module,
      module_build_cache: context.module_build_cache.clone(),
      force_build: context.force_build_modules.contains_key(&module_identifier),
    })])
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
