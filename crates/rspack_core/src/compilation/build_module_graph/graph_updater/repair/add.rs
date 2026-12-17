use rspack_error::Result;

use super::{TaskContext, build::BuildTask, lazy::process_unlazy_dependencies};
use crate::{
  BoxModule, DependencyRef, ModuleIdentifier, SelfModule,
  module_graph::{ModuleGraph, ModuleGraphModule},
  utils::task_loop::{Task, TaskResult, TaskType},
};

#[derive(Debug)]
pub struct AddTask {
  pub original_module_identifier: Option<ModuleIdentifier>,
  // A worker may already own the module and its build.
  pub module: Option<BoxModule>,
  pub module_identifier: ModuleIdentifier,
  pub dependencies: Vec<DependencyRef>,
  pub from_unlazy: bool,
}

#[async_trait::async_trait]
impl Task<TaskContext> for AddTask {
  fn get_task_type(&self) -> TaskType {
    TaskType::Main
  }
  async fn main_run(self: Box<Self>, context: &mut TaskContext) -> TaskResult<TaskContext> {
    self.run(context)
  }
}

impl AddTask {
  pub(super) fn run(self, context: &mut TaskContext) -> TaskResult<TaskContext> {
    let Self {
      original_module_identifier,
      module,
      module_identifier,
      dependencies,
      from_unlazy,
    } = self;

    // reuse module for self referenced module
    if module.as_ref().is_some_and(|m| m.is::<SelfModule>()) {
      let issuer = original_module_identifier.expect("self module should have issuer");

      set_resolved_module(
        &mut context.artifact.module_graph,
        original_module_identifier,
        dependencies,
        issuer,
      )?;

      return Ok(vec![]);
    }

    let artifact = &mut context.artifact;
    let graph = &mut artifact.module_graph;
    let lazy = &mut artifact.module_to_lazy_make;
    let added = graph
      .module_graph_module_by_identifier(&module_identifier)
      .is_none();
    if added {
      let mut mgm = ModuleGraphModule::new(module_identifier);
      // The first incoming edge processed by the writer determines the
      // issuer, even if a different worker claimed the build.
      mgm.set_issuer_if_unset(original_module_identifier);
      graph.add_module_graph_module(mgm);
      context
        .exports_info_artifact
        .new_exports_info(module_identifier);
      tracing::trace!("Module added: {module_identifier}");
    }

    let built = !added && graph.module_by_identifier(&module_identifier).is_some();
    let requested = if built {
      let ids = lazy.requested_forwarded_ids(module_identifier, &dependencies, graph);
      if ids.is_none()
        && module.is_none()
        && let Some(registry) = &context.shared.registry
      {
        registry.remember_resolved(module_identifier);
      }
      ids
    } else {
      lazy.record_pending_forwarded_ids(module_identifier, &dependencies, graph);
      None
    };

    set_resolved_module(
      graph,
      original_module_identifier,
      dependencies,
      module_identifier,
    )?;

    if added && let Some(module) = module {
      return Ok(vec![Box::new(BuildTask {
        module,
        shared: context.shared.clone(),
        force_build: context.force_build_modules.contains_key(&module_identifier),
      })]);
    }
    if from_unlazy && built {
      artifact.affected_modules.mark_as_add(&module_identifier);
    }
    Ok(requested.map_or_else(Vec::new, |ids| {
      process_unlazy_dependencies(lazy, graph, module_identifier, ids)
    }))
  }
}

pub(super) fn set_resolved_module(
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
