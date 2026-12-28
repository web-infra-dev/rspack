use std::{collections::VecDeque, sync::Arc};

use rspack_util::time::current_time;

use super::{TaskContext, process_dependencies::ProcessDependenciesTask};
use crate::{
  AsyncDependenciesBlockRef, BoxModule, BuildContext, DependenciesBlock, DependencyParents,
  DependencyRef, ModuleRef,
  compilation::build_module_graph::module_build_cache::ModuleBuildCache,
  module_declared_side_effect_free,
  utils::task_loop::{Task, TaskResult, TaskType},
};

#[derive(Debug)]
pub struct BuildTask {
  pub build_context: Arc<BuildContext>,
  pub module: BoxModule,
  pub module_build_cache: Option<ModuleBuildCache>,
  pub force_build: bool,
}

#[async_trait::async_trait]
impl Task<TaskContext> for BuildTask {
  fn get_task_type(&self) -> TaskType {
    TaskType::Background
  }
  async fn background_run(self: Box<Self>) -> TaskResult<TaskContext> {
    let Self {
      build_context,
      mut module,
      module_build_cache,
      force_build,
    } = *self;

    if let Some(module_build_cache) = &module_build_cache
      && module_build_cache
        .restore(&mut module, &build_context, force_build)
        .await?
    {
      return Ok(vec![Box::new(BuildResultTask {
        build_result: BuildTaskResult::Cached(module.finish()),
      })]);
    }

    let pending_cache = module_build_cache.map(|cache| (cache, current_time()));

    build_context
      .plugin_driver
      .compilation_hooks
      .build_module
      .call(
        build_context.compiler_id(),
        build_context.compilation_id(),
        &mut module,
      )
      .await?;

    let result = module.build(build_context, None).await?;

    if let Some((module_build_cache, build_start_time)) = pending_cache {
      module_build_cache.mark_pending(result.identifier(), build_start_time);
    }

    Ok(vec![Box::new(BuildResultTask {
      build_result: BuildTaskResult::Built(result),
    })])
  }
}

#[derive(Debug)]
pub(super) enum BuildTaskResult {
  Built(BoxModule),
  Cached(ModuleRef),
}

#[derive(Debug)]
pub(super) struct BuildResultTask {
  pub build_result: BuildTaskResult,
}

#[async_trait::async_trait]
impl Task<TaskContext> for BuildResultTask {
  fn get_task_type(&self) -> TaskType {
    TaskType::Main
  }
  async fn main_run(self: Box<Self>, context: &mut TaskContext) -> TaskResult<TaskContext> {
    let BuildResultTask { build_result } = *self;
    let module = match build_result {
      BuildTaskResult::Built(mut module) => {
        context.artifact.built_modules.insert(module.identifier());
        context
          .artifact
          .reconcile_normal_module_ref(module.as_ref(), false);
        context
          .plugin_driver()
          .compilation_hooks
          .succeed_module
          .call(context.compiler_id(), context.compilation_id(), &mut module)
          .await?;
        if module.build_result().error().is_some()
          && let Some(&build_meta) = context.force_build_modules.get(&module.identifier())
        {
          module.build_result_mut().build_meta = build_meta;
        }
        module.finish()
      }
      BuildTaskResult::Cached(module) => {
        context
          .artifact
          .reconcile_normal_module_ref(module.as_ref(), false);
        context
          .plugin_driver()
          .compilation_hooks
          .still_valid_module
          .call(
            context.compiler_id(),
            context.compilation_id(),
            module.as_ref(),
          )
          .await?;
        module
      }
    };

    let build_info = module.build_info();
    let module_identifier = module.identifier();

    if !module.diagnostics().is_empty() {
      context
        .artifact
        .make_failed_module
        .insert(module_identifier);
    }

    tracing::trace!("Module built: {}", module_identifier);
    let build_bailouts = &build_info.optimization_bailouts;
    if !build_bailouts.is_empty() {
      let bailouts = context
        .artifact
        .module_graph
        .get_optimization_bailout_mut(&module_identifier);
      // Leave room for a second bailout from module concatenation.
      bailouts.reserve_exact(build_bailouts.len().max(2));
      bailouts.extend_from_slice(build_bailouts);
    }
    context
      .artifact
      .file_dependencies
      .add_module_files(module_identifier, &build_info.dependencies.file);
    context
      .artifact
      .context_dependencies
      .add_module_files(module_identifier, build_info.dependencies.context());
    context
      .artifact
      .missing_dependencies
      .add_module_files(module_identifier, build_info.dependencies.missing());
    context
      .artifact
      .build_dependencies
      .add_module_files(module_identifier, build_info.dependencies.build());

    let module_graph = &mut context.artifact.module_graph;
    let side_effect_free = module_declared_side_effect_free(module.as_ref()) == Some(true);
    let mut queue = VecDeque::new();
    let dependencies = module.get_dependencies();
    let blocks = module.get_blocks();
    let mut all_dependencies = Vec::with_capacity(
      dependencies.len()
        + blocks
          .iter()
          .map(|block| block.get_dependencies().len())
          .sum::<usize>(),
    );
    let mut handle_block =
      |dependencies: &[DependencyRef], current_block: Option<&AsyncDependenciesBlockRef>| {
        for (index_in_block, dependency) in dependencies.iter().enumerate() {
          let dependency_id = module_graph.add_dependency_ref(dependency.clone());
          all_dependencies.push(dependency_id);
          module_graph.set_parents(
            dependency_id,
            DependencyParents {
              block: current_block.map(|block| block.identifier().index()),
              module: module_identifier,
              index_in_block: u32::try_from(index_in_block)
                .expect("too many dependencies in one block"),
            },
          );
        }
        if let Some(current_block) = current_block {
          debug_assert_eq!(current_block.parent(), &module_identifier);
          module_graph.add_block(current_block.clone());
        }
      };
    handle_block(dependencies, None);
    queue.extend(blocks.iter().cloned());

    while let Some(block) = queue.pop_front() {
      handle_block(block.get_dependencies(), Some(&block));
      queue.extend(block.get_blocks().iter().cloned());
    }

    {
      let mgm = module_graph.module_graph_module_by_identifier_mut(&module_identifier);
      mgm.all_dependencies_mut().clone_from(&all_dependencies);
    }
    let has_lazy_dependencies = context.artifact.module_to_lazy_make.classify(
      module_graph,
      module_identifier,
      module.get_dependencies(),
      side_effect_free,
    );

    module_graph.add_module(module);
    context
      .artifact
      .affected_modules
      .mark_as_add(&module_identifier);

    if has_lazy_dependencies {
      all_dependencies.retain(|dep| !module_graph.is_lazy_dependency(dep));
    }

    let process_dependencies = ProcessDependenciesTask {
      dependencies: all_dependencies,
      original_module_identifier: module_identifier,
      from_unlazy: false,
    };
    // On a fresh graph this synchronous task runs next on the same writer.
    // Keep it visible to the module executor, which tracks individual tasks.
    if context.module_build_registry.is_some() {
      process_dependencies.run(context)
    } else {
      Ok(vec![Box::new(process_dependencies)])
    }
  }
}
