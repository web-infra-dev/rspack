use std::{borrow::Cow, sync::Arc};

use rustc_hash::FxHashMap as HashMap;

use super::{TaskContext, context::SharedTaskContext, factorize::FactorizeTask};
use crate::{
  ContextDependency, DependencyId, DependencyRef, Module, ModuleIdentifier, ModuleRef,
  NormalModule,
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
    let Self {
      original_module_identifier,
      dependencies,
      from_unlazy,
    } = *self;

    // First mark all dependencies as added
    for dependency_id in &dependencies {
      context
        .artifact
        .affected_dependencies
        .mark_as_add(dependency_id);
    }

    let module_graph = &context.artifact.module_graph;

    if dependencies.is_empty() {
      return Ok(Vec::new());
    }
    let module = module_graph
      .module_by_identifier(&original_module_identifier)
      .expect("Module expected");
    Ok(factorize_tasks(
      &context.shared,
      module,
      dependencies
        .iter()
        .map(|id| module_graph.dependency_ref_by_id(id)),
      from_unlazy,
    ))
  }
}

// Group from immutable dependency handles, whether the parent is already in
// the graph or has just finished building on a worker.
pub(super) fn factorize_tasks<'a>(
  shared: &Arc<SharedTaskContext>,
  module: &ModuleRef,
  dependencies: impl Iterator<Item = &'a DependencyRef>,
  from_unlazy: bool,
) -> Vec<Box<dyn Task<TaskContext>>> {
  let mut sorted_dependencies = HashMap::default();
  for dependency in dependencies {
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
      sorted_dependencies
        .entry(resource_identifier)
        .or_insert_with(Vec::new)
        .push(dependency.clone());
    }
  }

  if sorted_dependencies.is_empty() {
    return Vec::new();
  }

  let resolve_options = module.get_resolve_options(&shared.build_context.compiler_options.module);
  let mut res: Vec<Box<dyn Task<TaskContext>>> = Vec::with_capacity(sorted_dependencies.len());
  let normal_module = module.downcast_ref::<NormalModule>();
  let issuer = normal_module.and_then(|m| m.name_for_condition());
  let original_module_source = normal_module.and_then(|m| m.build_result().source.as_ref());
  for dependencies in sorted_dependencies.into_values() {
    let dependency = &dependencies[0];
    let dependency_type = dependency.dependency_type();
    // TODO move module_factory calculate to dependency factories
    let module_factory = shared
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
    res.push(Box::new(FactorizeTask {
      shared: shared.clone(),
      module_factory,
      original_module_identifier: Some(module.identifier()),
      original_module_context: module.get_context().cloned(),
      original_module_source: original_module_source.cloned(),
      issuer: issuer.clone(),
      issuer_layer: module.get_layer().cloned(),
      dependencies,
      resolve_options: resolve_options.clone(),
      from_unlazy,
    }));
  }
  res
}
