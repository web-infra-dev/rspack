use std::any::Any;

use super::{
  super::graph_updater::repair::{
    context::TaskContext,
    factorize_add::{FactorizeAddResult, FactorizeAddTask},
    process_dependencies::ProcessDependenciesTask,
  },
  context::ExecutorTaskContext,
};
use crate::utils::task_loop::{Task, TaskResult, TaskType};

/// Transform tasks with TaskContext to tasks with ExecutorTaskContext.
pub fn overwrite_tasks(
  tasks: Vec<Box<dyn Task<TaskContext>>>,
) -> Vec<Box<dyn Task<ExecutorTaskContext>>> {
  tasks
    .into_iter()
    .map(|task| Box::new(OverwriteTask(task)) as Box<dyn Task<ExecutorTaskContext>>)
    .collect()
}

/// A wrapped task to run TaskContext task.
///
/// This task will intercept the result of the inner task and trigger tracker.on_*
#[derive(Debug)]
pub struct OverwriteTask(Box<dyn Task<TaskContext>>);

#[async_trait::async_trait]
impl Task<ExecutorTaskContext> for OverwriteTask {
  fn get_task_type(&self) -> TaskType {
    self.0.get_task_type()
  }

  async fn main_run(
    self: Box<Self>,
    context: &mut ExecutorTaskContext,
  ) -> TaskResult<ExecutorTaskContext> {
    let origin_task = self.0;
    let ExecutorTaskContext {
      origin_context,
      tracker,
      ..
    } = context;
    if origin_task.as_any().is::<FactorizeAddTask>() {
      let task = (origin_task as Box<dyn Any>)
        .downcast::<FactorizeAddTask>()
        .expect("task type was checked");
      let dep_id = *task.dependencies[0].id();
      let original_module_identifier = task.original_module_identifier;
      return Ok(match task.apply(origin_context)? {
        FactorizeAddResult::NoModule => {
          tracker.on_factorize_failed(origin_context, original_module_identifier, dep_id)
        }
        FactorizeAddResult::Resolved {
          module_identifier,
          tasks,
        } if tasks.is_empty() => tracker.on_add_resolved_module(
          origin_context,
          original_module_identifier,
          dep_id,
          module_identifier,
        ),
        FactorizeAddResult::Resolved {
          module_identifier,
          tasks,
        } => {
          tracker.on_add(module_identifier);
          overwrite_tasks(tasks)
        }
      });
    }

    // process dependencies
    if let Some(process_dependencies_task) = origin_task
      .as_any()
      .downcast_ref::<ProcessDependenciesTask>()
    {
      let original_module_identifier = process_dependencies_task.original_module_identifier;
      let mut res = overwrite_tasks(origin_task.main_run(origin_context).await?);
      res.extend(tracker.on_process_dependencies(
        origin_context,
        original_module_identifier,
        res.len(),
      ));
      return Ok(res);
    }

    // other task
    Ok(overwrite_tasks(origin_task.main_run(origin_context).await?))
  }

  async fn background_run(self: Box<Self>) -> TaskResult<ExecutorTaskContext> {
    let origin_task = self.0;
    Ok(overwrite_tasks(origin_task.background_run().await?))
  }
}
