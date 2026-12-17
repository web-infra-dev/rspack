use std::borrow::Cow;

use rustc_hash::FxHashMap as HashMap;

use super::{TaskContext, factorize::FactorizeTask};
use crate::{
  ContextDependency, DependenciesBlock, DependencyId, Module, ModuleIdentifier, NormalModule,
  utils::task_loop::{Task, TaskResult, TaskType},
};

#[derive(Debug)]
pub struct ProcessDependenciesTask {
  pub original_module_identifier: ModuleIdentifier,
  pub dependencies: Vec<DependencyId>,
  pub from_unlazy: bool,
}

#[async_trait::async_trait]
impl Task<TaskContext> for ProcessDependenciesTask {
  fn get_task_type(&self) -> TaskType {
    TaskType::Main
  }

  async fn main_run(self: Box<Self>, context: &mut TaskContext) -> TaskResult<TaskContext> {
    self.run(context)
  }
}

impl ProcessDependenciesTask {
  pub(super) fn run(self, context: &mut TaskContext) -> TaskResult<TaskContext> {
    let Self {
      original_module_identifier,
      dependencies,
      from_unlazy,
    } = self;
    let mut dependencies_by_resource = HashMap::default();

    // First mark all dependencies as added
    for dependency_id in &dependencies {
      context
        .artifact
        .affected_dependencies
        .mark_as_add(dependency_id);
    }

    let module_graph = &context.artifact.module_graph;

    for dependency_id in dependencies {
      let dependency = module_graph.dependency_by_id(&dependency_id);
      // FIXME: now only module/context dependency can put into resolve queue.
      // FIXME: should align webpack
      let resource_identifier = if let Some(module_dependency) = dependency.as_module_dependency() {
        // TODO need implement more dependency `resource_identifier()`
        // https://github.com/webpack/webpack/blob/main/lib/Compilation.js#L1621
        let id = if let Some(resource_identifier) = module_dependency.resource_identifier() {
          Cow::Borrowed(resource_identifier)
        } else {
          Cow::Owned(format!(
            "{}|{}",
            module_dependency.dependency_type(),
            module_dependency.request()
          ))
        };
        Some(id)
      } else {
        dependency
          .as_context_dependency()
          .map(|d| Cow::Borrowed(ContextDependency::resource_identifier(d)))
      };

      if let Some(resource_identifier) = resource_identifier {
        let dependency = module_graph.dependency_ref_by_id(&dependency_id).clone();
        dependencies_by_resource
          .entry(resource_identifier)
          .or_insert(vec![])
          .push(dependency);
      }
    }

    if dependencies_by_resource.is_empty() {
      return Ok(Vec::new());
    }

    let module = module_graph
      .module_by_identifier(&original_module_identifier)
      .expect("Module expected");

    let resolve_options =
      module.get_resolve_options(&context.build_context.compiler_options.module);
    let prioritize_blocks =
      context.fresh_graph_scheduler.is_some() && !module.get_block_refs().is_empty();
    let mut tasks: Vec<Box<dyn Task<TaskContext>>> =
      Vec::with_capacity(dependencies_by_resource.len());
    let mut block_tasks = Vec::new();
    for dependencies in dependencies_by_resource.into_values() {
      let original_module_source = module
        .downcast_ref::<NormalModule>()
        .and_then(|m| m.build_result().source.clone());
      let dependency = &dependencies[0];
      let dependency_type = dependency.dependency_type();
      // TODO move module_factory calculate to dependency factories
      let module_factory = context
        .dependency_factories
        .get(dependency_type)
        .unwrap_or_else(|| {
          panic!(
            "No module factory available for dependency type: {}, resourceIdentifier: {:?}",
            dependency_type,
            dependency.resource_identifier()
          )
        })
        .clone();
      let queue = if prioritize_blocks && module_graph.get_parent_block(dependency.id()).is_some() {
        &mut block_tasks
      } else {
        &mut tasks
      };
      queue.push(Box::new(FactorizeTask {
        fresh_graph_scheduler: context.fresh_graph_scheduler.clone(),
        build_context: context.build_context.clone(),
        module_factory,
        original_module_identifier: Some(module.identifier()),
        original_module_context: module.get_context().cloned(),
        original_module_source,
        issuer: module
          .downcast_ref::<NormalModule>()
          .and_then(|module| module.name_for_condition()),
        issuer_layer: module.get_layer().cloned(),
        dependencies,
        resolve_options: resolve_options.clone(),
        from_unlazy,
      }));
    }
    // The task loop dispatches siblings in reverse order. Start async blocks
    // first so their descendants can overlap with the parent's other imports.
    tasks.append(&mut block_tasks);
    Ok(tasks)
  }
}
