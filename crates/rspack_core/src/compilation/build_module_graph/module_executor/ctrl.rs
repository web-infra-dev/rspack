use tokio::sync::mpsc::UnboundedReceiver;

use super::{context::ExecutorTaskContext, entry::EntryTask};
use crate::utils::task_loop::{BackgroundResult, Continuation, Task, TaskType};

/// Event for CtrlTask
#[derive(Debug)]
pub enum Event {
  /// Trigger a import module task
  ImportModule(EntryTask),
  /// Stop
  Stop,
}

/// A background task to make task loop without exit and dynamically add entry tasks.
#[derive(Debug)]
pub struct CtrlTask {
  pub event_receiver: UnboundedReceiver<Event>,
}

#[async_trait::async_trait]
impl Task<ExecutorTaskContext> for CtrlTask {
  fn get_task_type(&self) -> TaskType {
    TaskType::Background
  }

  async fn background_run(
    mut self: Box<Self>,
    next: &mut Continuation<ExecutorTaskContext>,
  ) -> BackgroundResult<ExecutorTaskContext> {
    let Some(Event::ImportModule(entry)) = self.event_receiver.recv().await else {
      return Ok(None);
    };
    *next = Some(self);
    Ok(Some(Box::new(entry)))
  }
}
