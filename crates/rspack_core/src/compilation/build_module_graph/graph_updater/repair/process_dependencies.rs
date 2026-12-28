use std::{borrow::Cow, sync::Arc};

use rspack_util::concat_string;
use rustc_hash::FxHashMap as HashMap;

use super::{TaskContext, factorize::FactorizeTask};
use crate::{
  ContextDependency, DependencyId, Module, ModuleIdentifier, NormalModule,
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
    let mut dependencies_by_resource = HashMap::default();

    if context.track_dependency_mutations {
      for dependency_id in &dependencies {
        context
          .artifact
          .affected_dependencies
          .mark_as_add(dependency_id);
      }
    }

    let module_graph = &context.artifact.module_graph;
    let module = module_graph.module_by_identifier(&original_module_identifier);
    let side_effect_free =
      module.is_some_and(|module| module_declared_side_effect_free(module.as_ref()) == Some(true));

    for dependency_id in dependencies {
      let dependency = module_graph.dependency_ref_by_id(&dependency_id);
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
      return Ok(Vec::new());
    }

    let module = module.expect("Module expected");

    let normal_module = module.downcast_ref::<NormalModule>();
    let original_module_context = module.get_context();
    let issuer_layer = module.get_layer();
    let original_module_source = normal_module.and_then(|m| m.build_result().source.as_ref());
    let resolve_options = module.get_resolve_options(&context.compiler_options().module);
    let mut tasks: Vec<Box<dyn Task<TaskContext>>> =
      Vec::with_capacity(dependencies_by_resource.len());
    let mut issuer = normal_module.map(|m| Arc::<str>::from(m.name_for_condition_str()));
    let mut groups = dependencies_by_resource.into_values();
    while let Some(dependencies) = groups.next() {
      let dependency = &dependencies[0];
      let dependency_type = dependency.dependency_type();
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
      tasks.push(Box::new(FactorizeTask {
        module_build_registry: context.module_build_registry.clone(),
        build_context: context.build_context.clone(),
        module_factory,
        original_module_identifier: Some(original_module_identifier),
        original_module_context: original_module_context.cloned(),
        original_module_source: original_module_source.cloned(),
        issuer: if groups.len() == 0 {
          issuer.take()
        } else {
          issuer.clone()
        },
        issuer_layer: issuer_layer.cloned(),
        dependencies,
        resolve_options: resolve_options.clone(),
        from_unlazy,
      }));
    }
    Ok(tasks)
  }
}
