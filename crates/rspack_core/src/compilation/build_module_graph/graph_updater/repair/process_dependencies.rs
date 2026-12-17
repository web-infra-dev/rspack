use std::{borrow::Cow, sync::Arc};

use rustc_hash::FxHashMap as HashMap;

use super::{TaskContext, context::SharedTaskContext, factorize::FactorizeTask};
use crate::{
  ContextDependency, DependencyId, DependencyRef, ModuleIdentifier, ModuleRef,
  utils::{
    incremental_info::IncrementalInfo,
    task_loop::{Task, TaskResult, TaskType},
  },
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
      &mut context.artifact.affected_dependencies,
      from_unlazy,
    ))
  }
}

pub(super) fn factorize_tasks<'a>(
  shared: &Arc<SharedTaskContext>,
  module: &ModuleRef,
  dependencies: impl Iterator<Item = &'a DependencyRef>,
  affected: &mut IncrementalInfo<DependencyId>,
  from_unlazy: bool,
) -> Vec<Box<dyn Task<TaskContext>>> {
  let mut groups = HashMap::default();
  for dependency in dependencies {
    affected.mark_as_add(dependency.id());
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
      groups
        .entry(resource_identifier)
        .or_insert_with(|| Vec::with_capacity(2))
        .push(dependency.clone());
    }
  }

  if groups.is_empty() {
    return Vec::new();
  }

  let resolve_options = module.get_resolve_options(&shared.build_context.compiler_options.module);
  let mut res: Vec<Box<dyn Task<TaskContext>>> = Vec::with_capacity(groups.len());
  for dependencies in groups.into_values() {
    res.push(Box::new(FactorizeTask {
      shared: shared.clone(),
      parent: Some(module.clone()),
      issuer_layer: module.get_layer().cloned(),
      dependencies,
      resolve_options: resolve_options.clone(),
      from_unlazy,
    }));
  }
  res
}
