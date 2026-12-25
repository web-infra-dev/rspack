use std::{borrow::Cow, sync::Arc};

use rspack_util::concat_string;
use rustc_hash::FxHashMap as HashMap;

use super::{
  TaskContext,
  build::all_blocks,
  factorize::{FactorizeTask, ModuleBuildRegistry},
  writer::LazyIds,
};
use crate::{
  BuildContext, ContextDependency, DependenciesBlock, DependencyId, DependencyRef, DependencyType,
  Module, ModuleFactory, ModuleIdentifier, ModuleRef, NormalModule,
  module_declared_side_effect_free,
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

    let module_graph = &context.artifact.module_graph;
    let module = module_graph
      .module_by_identifier(&original_module_identifier)
      .expect("Module expected");
    if let Some(fresh) = &mut context.fresh_graph {
      debug_assert!(from_unlazy);
      let activated = fresh.activate(dependencies);
      return Ok(GroupDependenciesTask::schedule(
        context,
        module,
        GroupSource::Activated(activated),
      ));
    }
    if context.track_dependency_mutations {
      for dependency_id in &dependencies {
        context
          .artifact
          .affected_dependencies
          .mark_as_add(dependency_id);
      }
    }
    let dependencies = dependencies
      .iter()
      .map(|id| module_graph.dependency_ref_by_id(id));
    Ok(group_dependencies(
      module,
      dependencies,
      &context.build_context,
      &context.dependency_factories,
      &context.module_build_registry,
      from_unlazy,
    ))
  }
}

#[derive(Debug)]
pub(super) enum GroupSource {
  Built(LazyIds),
  Activated(Vec<DependencyRef>),
}

#[derive(Debug)]
pub(super) struct GroupDependenciesTask {
  module: ModuleRef,
  source: GroupSource,
  build_context: Arc<BuildContext>,
  factories: Arc<HashMap<DependencyType, Arc<dyn ModuleFactory>>>,
  registry: Option<Arc<ModuleBuildRegistry>>,
}

impl GroupDependenciesTask {
  pub(super) fn schedule(
    context: &TaskContext,
    module: &ModuleRef,
    source: GroupSource,
  ) -> Vec<Box<dyn Task<TaskContext>>> {
    vec![Box::new(Self {
      module: module.clone(),
      source,
      build_context: context.build_context.clone(),
      factories: context.dependency_factories.clone(),
      registry: context.module_build_registry.clone(),
    })]
  }
}

#[async_trait::async_trait]
impl Task<TaskContext> for GroupDependenciesTask {
  fn get_task_type(&self) -> TaskType {
    TaskType::Background
  }

  async fn background_run(self: Box<Self>) -> TaskResult<TaskContext> {
    let lazy = match &self.source {
      GroupSource::Activated(dependencies) => {
        return Ok(group_dependencies(
          &self.module,
          dependencies.iter(),
          &self.build_context,
          &self.factories,
          &self.registry,
          true,
        ));
      }
      GroupSource::Built(lazy) => lazy,
    };
    let dependencies = self
      .module
      .get_dependencies()
      .iter()
      .filter(|dep| lazy.as_ref().is_none_or(|lazy| !lazy.contains(dep.id())))
      .chain(all_blocks(&self.module).flat_map(|block| block.get_dependencies()));
    Ok(group_dependencies(
      &self.module,
      dependencies,
      &self.build_context,
      &self.factories,
      &self.registry,
      false,
    ))
  }
}

fn group_dependencies<'a>(
  module: &ModuleRef,
  dependencies: impl Iterator<Item = &'a DependencyRef>,
  build_context: &Arc<BuildContext>,
  factories: &HashMap<DependencyType, Arc<dyn ModuleFactory>>,
  registry: &Option<Arc<ModuleBuildRegistry>>,
  from_unlazy: bool,
) -> Vec<Box<dyn Task<TaskContext>>> {
  let mut dependencies_by_resource = HashMap::default();
  let side_effect_free = module_declared_side_effect_free(module.as_ref()) == Some(true);
  for dependency in dependencies {
    // FIXME: now only module/context dependency can put into resolve queue.
    // FIXME: should align webpack
    let resource_identifier = if let Some(module_dependency) = dependency.as_module_dependency() {
      // TODO need implement more dependency `resource_identifier()`
      // https://github.com/webpack/webpack/blob/main/lib/Compilation.js#L1621
      let id = if let Some(resource_identifier) = module_dependency.resource_identifier() {
        Cow::Borrowed(resource_identifier)
      } else {
        Cow::Owned(concat_string!(
          module_dependency.dependency_type().as_str(),
          "|",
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
      // Lazy re-exports get their own batch, so batches don't depend on build order
      let lazyable_reexport = side_effect_free && dependency.lazy_role().is_some();

      dependencies_by_resource
        .entry((resource_identifier, lazyable_reexport))
        .or_insert(vec![])
        .push(dependency.clone());
    }
  }

  if dependencies_by_resource.is_empty() {
    return Vec::new();
  }

  let normal_module = module.downcast_ref::<NormalModule>();
  let resolve_options = module.get_resolve_options(&build_context.compiler_options().module);
  let mut tasks: Vec<Box<dyn Task<TaskContext>>> =
    Vec::with_capacity(dependencies_by_resource.len());
  for dependencies in dependencies_by_resource.into_values() {
    let original_module_source = normal_module.and_then(|m| m.build_result().source.clone());
    let dependency = &dependencies[0];
    let dependency_type = dependency.dependency_type();
    let module_factory = factories
      .get(dependency_type)
      .unwrap_or_else(|| {
        panic!(
          "No module factory available for dependency type: {}, resourceIdentifier: {:?}",
          dependency_type,
          dependency.resource_identifier()
        )
      })
      .clone();
    tasks.push(Box::new(FactorizeTask {
      module_build_registry: registry.clone(),
      build_context: build_context.clone(),
      module_factory,
      original_module_identifier: Some(module.identifier()),
      original_module_context: module.get_context().cloned(),
      original_module_source,
      issuer: normal_module.and_then(|module| module.name_for_condition()),
      issuer_layer: module.get_layer().cloned(),
      dependencies,
      resolve_options: resolve_options.clone(),
      from_unlazy,
    }));
  }
  tasks
}
