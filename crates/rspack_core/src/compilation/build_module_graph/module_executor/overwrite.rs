use super::{
  super::graph_updater::repair::{
    build::BuildTask, context::TaskContext, factorize::FactorizeResultTask,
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
    // Factorization and adding the edge run in one writer task.
    if let Some(result) = origin_task.downcast_ref::<FactorizeResultTask>() {
      let dep_id = *result.dependencies[0].id();
      let parent = result.original_module_identifier;
      let target = result.resolved_module_identifier();
      let tasks = origin_task.main_run(origin_context).await?;
      let mut built = false;
      for task in &tasks {
        if task.downcast_ref::<BuildTask>().is_some() {
          built = true;
        } else if let Some(task) = task.downcast_ref::<ProcessDependenciesTask>() {
          tracker.on_unlazy(task.original_module_identifier);
        }
      }
      let mut tasks = overwrite_tasks(tasks);
      match target {
        None => tasks.extend(tracker.on_factorize_failed(origin_context, parent, dep_id)),
        Some(id) if built => tracker.on_add(id),
        Some(id) => {
          tasks.extend(tracker.on_add_resolved_module(origin_context, parent, dep_id, id))
        }
      }
      return Ok(tasks);
    }

    // process dependencies
    if let Some(process_dependencies_task) = origin_task.downcast_ref::<ProcessDependenciesTask>() {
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
