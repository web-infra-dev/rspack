use std::{collections::VecDeque, sync::Arc};

use rspack_util::time::current_time;

use super::{
  TaskContext,
  context::SharedTaskContext,
  process_dependencies::{ProcessDependenciesTask, factorize_tasks},
};
use crate::{
  AsyncDependenciesBlockRef, BoxModule, DependenciesBlock, DependencyParents, DependencyRef,
  LazyRole, ModuleRef, NormalModule, module_declared_side_effect_free,
  utils::task_loop::{Task, TaskResult, TaskType},
};

// Group and register dependencies in the same breadth-first order.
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
    children: &mut Vec<Box<dyn Task<TaskContext>>>,
  ) -> TaskResult<TaskContext> {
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
      return Ok(vec![Box::new(BuildResultTask {
        build_result: BuildTaskResult::Cached(module.finish()),
      })]);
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

    let mut result = module.build(build_context.clone(), None).await?;

    if let Some((module_build_cache, build_start_time)) = pending_cache {
      module_build_cache.mark_pending(result.identifier(), build_start_time);
    }

    if shared.build_issuers.is_some()
      && result.is::<NormalModule>()
      && result.build_result().error().is_none()
    {
      // Hooks may still change the dependency list. Freeze the module only
      // after the hook returns and plan the exact same dependencies as repair.
      plugin_driver
        .compilation_hooks
        .succeed_module
        .call(
          build_context.compiler_id,
          build_context.compilation_id,
          &mut result,
        )
        .await?;
      let module = result.finish();
      // Only re-exports of side-effect-free modules need incoming edges
      // to decide which dependencies to resolve.
      let needs_graph = module_declared_side_effect_free(module.as_ref()) == Some(true)
        && module
          .get_dependencies()
          .iter()
          .any(|d| !matches!(d.lazy_role(), None | Some(LazyRole::LocalExport(_))));
      if !needs_graph {
        *children = factorize_tasks(
          &shared,
          &module,
          module
            .get_dependencies()
            .iter()
            .chain(nested_blocks(&module).flat_map(|b| b.get_dependencies())),
          false,
        );
      }
      return Ok(vec![Box::new(BuildResultTask {
        build_result: BuildTaskResult::Finished {
          module,
          dispatched: !needs_graph,
        },
      })]);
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
  Finished { module: ModuleRef, dispatched: bool },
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
    let build_context = &context.shared.build_context;
    let plugin_driver = &build_context.plugin_driver;
    let (module, dispatched) = match self.build_result {
      BuildTaskResult::Finished { module, dispatched } => (module, dispatched),
      BuildTaskResult::Built(mut module) => {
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
        (module.finish(), false)
      }
      BuildTaskResult::Cached(module) => {
        plugin_driver
          .compilation_hooks
          .still_valid_module
          .call(
            build_context.compiler_id,
            build_context.compilation_id,
            module.as_ref(),
          )
          .await?;
        (module, false)
      }
    };

    let build_info = module.build_info();

    if !module.diagnostics().is_empty() {
      context
        .artifact
        .make_failed_module
        .insert(module.identifier());
    }

    tracing::trace!("Module built: {}", module.identifier());
    context
      .artifact
      .module_graph
      .get_optimization_bailout_mut(&module.identifier())
      .extend_from_slice(&build_info.optimization_bailouts);
    context
      .artifact
      .file_dependencies
      .add_module_files(module.identifier(), &build_info.dependencies.file);
    context
      .artifact
      .context_dependencies
      .add_module_files(module.identifier(), &build_info.dependencies.context);
    context
      .artifact
      .missing_dependencies
      .add_module_files(module.identifier(), &build_info.dependencies.missing);
    context
      .artifact
      .build_dependencies
      .add_module_files(module.identifier(), &build_info.dependencies.build);

    let module_graph = &mut context.artifact.module_graph;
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
              module: module.identifier(),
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

    {
      let mgm = module_graph.module_graph_module_by_identifier_mut(&module.identifier());
      if dispatched {
        for id in &all_dependencies {
          context.artifact.affected_dependencies.mark_as_add(id);
        }
        *mgm.all_dependencies_mut() = std::mem::take(&mut all_dependencies);
      } else {
        mgm.all_dependencies_mut().clone_from(&all_dependencies);
      }
    }

    let module_identifier = module.identifier();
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

    if dispatched {
      debug_assert!(!has_lazy_dependencies);
      return Ok(Vec::new());
    }
    if has_lazy_dependencies {
      all_dependencies.retain(|dep| !module_graph.is_lazy_dependency(dep));
    }

    Ok(vec![Box::new(ProcessDependenciesTask {
      dependencies: all_dependencies,
      original_module_identifier: module_identifier,
      from_unlazy: false,
    })])
  }
}
