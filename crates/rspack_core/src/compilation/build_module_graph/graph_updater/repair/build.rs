use std::{collections::VecDeque, sync::Arc};

use rspack_util::time::current_time;

use super::{
  TaskContext,
  context::SharedTaskContext,
  process_dependencies::{ProcessDependenciesTask, factorize_tasks},
};
use crate::{
  AsyncDependenciesBlockRef, BoxModule, DependenciesBlock, DependencyParents, DependencyRef,
  ModuleRef, module_declared_side_effect_free,
  utils::task_loop::{BackgroundResult, Continuation, Task, TaskResult, TaskType},
};

// Register nested dependencies in breadth-first order.
fn nested_blocks(module: &ModuleRef) -> impl Iterator<Item = &AsyncDependenciesBlockRef> {
  let mut queue = VecDeque::from_iter(module.get_block_refs());
  std::iter::from_fn(move || {
    let block = queue.pop_front()?;
    queue.extend(block.get_block_refs());
    Some(block)
  })
}

#[derive(Debug)]
pub struct BuildTask {
  pub(super) shared: Arc<SharedTaskContext>,
  pub module: BoxModule,
  pub force_build: bool,
}

#[async_trait::async_trait]
impl Task<TaskContext> for BuildTask {
  fn get_task_type(&self) -> TaskType {
    TaskType::Background
  }
  async fn background_run(
    self: Box<Self>,
    _next: &mut Continuation<TaskContext>,
  ) -> BackgroundResult<TaskContext> {
    let Self {
      shared,
      mut module,
      force_build,
    } = *self;
    let build_context = &shared.build_context;
    let plugin_driver = &build_context.plugin_driver;
    let module_build_cache = shared.module_build_cache.as_ref();

    if let Some(module_build_cache) = module_build_cache
      && module_build_cache
        .restore(&mut module, build_context, force_build)
        .await?
    {
      return Ok(Some(Box::new(BuildResultTask::Cached(module.finish()))));
    }

    let pending_cache = module_build_cache.map(|cache| (cache, current_time()));

    plugin_driver
      .compilation_hooks
      .build_module
      .call(
        build_context.compiler_id,
        build_context.compilation_id,
        &mut module,
      )
      .await?;

    let result = module.build(build_context.clone(), None).await?;

    if let Some((module_build_cache, build_start_time)) = pending_cache {
      module_build_cache.mark_pending(result.identifier(), build_start_time);
    }

    Ok(Some(Box::new(BuildResultTask::Built(result))))
  }
}

#[derive(Debug)]
enum BuildResultTask {
  Built(BoxModule),
  Cached(ModuleRef),
}

#[async_trait::async_trait]
impl Task<TaskContext> for BuildResultTask {
  fn get_task_type(&self) -> TaskType {
    TaskType::Main
  }
  async fn main_run(self: Box<Self>, context: &mut TaskContext) -> TaskResult<TaskContext> {
    let build_context = &context.shared.build_context;
    let plugin_driver = &build_context.plugin_driver;
    // Run success hooks on the writer. After a fatal error we drain workers
    // without running hooks for their late results.
    let module = match *self {
      Self::Built(mut module) => {
        plugin_driver
          .compilation_hooks
          .succeed_module
          .call(
            build_context.compiler_id,
            build_context.compilation_id,
            &mut module,
          )
          .await?;
        if module.build_result().error().is_some()
          && let Some(&build_meta) = context.force_build_modules.get(&module.identifier())
        {
          module.build_result_mut().build_meta = build_meta;
        }
        module.finish()
      }
      Self::Cached(module) => {
        plugin_driver
          .compilation_hooks
          .still_valid_module
          .call(
            build_context.compiler_id,
            build_context.compilation_id,
            module.as_ref(),
          )
          .await?;
        module
      }
    };

    let module_identifier = module.identifier();
    let build_info = module.build_info();
    let artifact = &mut context.artifact;

    if !module.diagnostics().is_empty() {
      artifact.make_failed_module.insert(module_identifier);
    }

    tracing::trace!("Module built: {}", module_identifier);
    artifact
      .module_graph
      .get_optimization_bailout_mut(&module_identifier)
      .extend_from_slice(&build_info.optimization_bailouts);
    artifact
      .file_dependencies
      .add_module_files(module_identifier, &build_info.dependencies.file);
    artifact
      .context_dependencies
      .add_module_files(module_identifier, &build_info.dependencies.context);
    artifact
      .missing_dependencies
      .add_module_files(module_identifier, &build_info.dependencies.missing);
    artifact
      .build_dependencies
      .add_module_files(module_identifier, &build_info.dependencies.build);

    let module_graph = &mut artifact.module_graph;
    let side_effect_free = module_declared_side_effect_free(module.as_ref()) == Some(true);
    let mut all_dependencies = Vec::with_capacity(module.get_dependencies().len());
    let mut handle_block =
      |dependencies: &[DependencyRef], current_block: Option<&AsyncDependenciesBlockRef>| {
        for (index_in_block, dependency) in dependencies.iter().enumerate() {
          let dependency_id = *dependency.id();
          all_dependencies.push(dependency_id);
          module_graph.set_parents(
            dependency_id,
            DependencyParents {
              block: current_block.map(|block| block.identifier()),
              module: module_identifier,
              index_in_block,
            },
          );
          module_graph.add_dependency_ref(dependency.clone());
        }
        if let Some(current_block) = current_block {
          module_graph.add_block(current_block.clone());
        }
      };
    handle_block(module.get_dependencies(), None);
    for block in nested_blocks(&module) {
      handle_block(block.get_dependencies(), Some(block));
    }

    let has_lazy_dependencies = artifact.module_to_lazy_make.classify(
      module_graph,
      module_identifier,
      module.get_dependencies(),
      side_effect_free,
    );

    artifact.affected_modules.mark_as_add(&module_identifier);
    // The executor observes ProcessDependenciesTask. On a fresh graph we
    // already have the dependency handles and can group them directly.
    let tasks = if context.shared.registry.is_some() {
      let dependencies = module
        .get_dependencies()
        .iter()
        .chain(nested_blocks(&module).flat_map(|block| block.get_dependencies()))
        .filter(|dep| !has_lazy_dependencies || !module_graph.is_lazy_dependency(dep.id()));
      factorize_tasks(
        &context.shared,
        &module,
        dependencies,
        &mut artifact.affected_dependencies,
        false,
      )
    } else {
      let dependencies = all_dependencies
        .iter()
        .copied()
        .filter(|id| !has_lazy_dependencies || !module_graph.is_lazy_dependency(id))
        .collect();
      vec![Box::new(ProcessDependenciesTask {
        dependencies,
        original_module_identifier: module_identifier,
        from_unlazy: false,
      }) as Box<dyn Task<TaskContext>>]
    };
    let mgm = module_graph.module_graph_module_by_identifier_mut(&module_identifier);
    *mgm.all_dependencies_mut() = all_dependencies;
    module_graph.add_module(module);
    Ok(tasks)
  }
}
