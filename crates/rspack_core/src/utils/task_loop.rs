use std::{
  any::Any,
  fmt::Debug,
  sync::{Arc, OnceLock},
};

use rspack_error::{Error, Result};
use smallvec::SmallVec;
use tokio::{
  sync::mpsc::{self, UnboundedReceiver, UnboundedSender},
  task,
};
use tracing::Instrument;

/// Result returned by task
///
/// The success value will contain the tasks that should run next
pub type TaskResult<Ctx> = Result<Vec<Box<dyn Task<Ctx>>>>;

/// Task type
pub enum TaskType {
  /// Main Task
  Main,
  /// Background Task
  Background,
}

/// Used for define tasks
///
/// See test for more example
#[async_trait::async_trait]
pub trait Task<Ctx>: Debug + Send + Any {
  /// Return the task type
  ///
  /// Return `TaskType::Main` will run `self::main_run`
  /// Return `TaskType::Background` will run `self::background_run`
  fn get_task_type(&self) -> TaskType;

  /// can be running in main thread
  async fn main_run(self: Box<Self>, _context: &mut Ctx) -> TaskResult<Ctx> {
    unreachable!();
  }

  /// Main tasks are queued in order. Background tasks run independently of
  /// the writer, and the last one may continue on this worker.
  async fn background_run(self: Box<Self>) -> TaskResult<Ctx> {
    unreachable!();
  }
}

impl<Ctx: 'static> dyn Task<Ctx> {
  pub fn downcast_ref<T: Task<Ctx>>(&self) -> Option<&T> {
    (self as &dyn Any).downcast_ref()
  }
}

enum WorkerMessage<Ctx> {
  /// The worker continues its own chain and may start additional chains.
  TasksReady {
    main_tasks: Vec<Box<dyn Task<Ctx>>>,
    additional_chains: usize,
  },
  /// Each chain reports completion once while the loop is alive, even on failure.
  ChainFinished(Vec<Box<dyn Task<Ctx>>>),
}

struct WorkerState<Ctx> {
  sender: UnboundedSender<WorkerMessage<Ctx>>,
  /// Publish the first failure independently of the queue of successful tasks.
  /// Its presence also tells workers to stop starting new tasks.
  first_error: OnceLock<Error>,
}

struct TaskLoop<Ctx> {
  worker_state: Arc<WorkerState<Ctx>>,
  receiver: UnboundedReceiver<WorkerMessage<Ctx>>,
  pending_chains: usize,
}

impl<Ctx: 'static> TaskLoop<Ctx> {
  fn new() -> Self {
    let (sender, receiver) = mpsc::unbounded_channel();
    Self {
      worker_state: Arc::new(WorkerState {
        sender,
        first_error: OnceLock::new(),
      }),
      receiver,
      pending_chains: 0,
    }
  }

  async fn receive(&mut self) -> Vec<Box<dyn Task<Ctx>>> {
    // A ready result should not consume Tokio's cooperative budget. Yielding
    // here can leave the only graph writer queued behind its own producers.
    let message = match self.receiver.try_recv() {
      Ok(message) => message,
      Err(_) => self.receiver.recv().await.expect("task loop owns a sender"),
    };
    match message {
      WorkerMessage::TasksReady {
        main_tasks,
        additional_chains,
      } => {
        self.pending_chains += additional_chains;
        main_tasks
      }
      WorkerMessage::ChainFinished(tasks) => {
        self.pending_chains -= 1;
        tasks
      }
    }
  }

  async fn run(
    &mut self,
    ctx: &mut Ctx,
    mut main_tasks: Vec<Box<dyn Task<Ctx>>>,
    background_tasks: Vec<Box<dyn Task<Ctx>>>,
  ) -> Result<()> {
    for task in background_tasks {
      debug_assert!(matches!(task.get_task_type(), TaskType::Background));
      if self.worker_state.first_error.get().is_some() {
        break;
      }
      self.spawn(task);
    }

    // Reuse the initial queue as a stack, preserving the caller's task order.
    main_tasks.reverse();
    let mut ready = Vec::new();
    loop {
      let next = self.schedule(ready, &mut main_tasks);
      // A worker can fail while the writer awaits a hook or dispatches a batch.
      // Check before running any local follow-up or previously queued success.
      if let Some(error) = self.worker_state.first_error.get() {
        return Err(error.clone());
      }
      ready = if let Some(task) = next {
        debug_assert!(matches!(task.get_task_type(), TaskType::Main));
        task.main_run(ctx).await?
      } else if self.pending_chains > 0 {
        self.receive().await
      } else {
        return Ok(());
      };
    }
  }

  /// Dispatch background work and return the next task for the graph writer.
  fn schedule(
    &mut self,
    mut tasks: Vec<Box<dyn Task<Ctx>>>,
    main_tasks: &mut Vec<Box<dyn Task<Ctx>>>,
  ) -> Option<Box<dyn Task<Ctx>>> {
    // Most worker messages contain a single graph update.
    if tasks.len() == 1
      && let Some(task) = tasks.pop_if(|t| matches!(t.get_task_type(), TaskType::Main))
    {
      return Some(task);
    }

    for task in tasks.into_iter().rev() {
      match task.get_task_type() {
        TaskType::Main => main_tasks.push(task),
        TaskType::Background if self.worker_state.first_error.get().is_some() => break,
        TaskType::Background => self.spawn(task),
      }
    }
    main_tasks.pop()
  }

  fn spawn(&mut self, task: Box<dyn Task<Ctx>>) {
    self.pending_chains += 1;
    self.worker_state.spawn(task);
  }
}

impl<Ctx: 'static> WorkerState<Ctx> {
  fn spawn(self: &Arc<Self>, task: Box<dyn Task<Ctx>>) {
    rspack_tasks::spawn_in_compiler_context(task::unconstrained(
      self.clone().run_chain(task).in_current_span(),
    ));
  }

  async fn run_chain(self: Arc<Self>, mut task: Box<dyn Task<Ctx>>) {
    let tasks = loop {
      // A dropped task loop closes the receiver without publishing an error.
      // A chain of single background tasks may never send a ready message.
      if self.sender.is_closed() {
        return;
      }
      if self.first_error.get().is_some() {
        break Vec::new();
      }
      let mut tasks = match task.background_run().await {
        Ok(tasks) => tasks,
        Err(error) => {
          let _ = self.first_error.set(error);
          break Vec::new();
        }
      };
      // The writer may be waiting on any of these background tasks. Keep the
      // usual Factorize -> Build continuation inline without allocating.
      let mut background = tasks
        .extract_if(.., |t| matches!(t.get_task_type(), TaskType::Background))
        .collect::<SmallVec<[_; 1]>>();
      let Some(next) = background.pop() else {
        break tasks;
      };
      if !tasks.is_empty() || !background.is_empty() {
        // Publish graph updates and account for sibling chains before any
        // of them can send a result, including during error cleanup.
        let message = WorkerMessage::TasksReady {
          main_tasks: tasks,
          additional_chains: background.len(),
        };
        if self.sender.send(message).is_err() {
          return;
        }
        for sibling in background {
          self.spawn(sibling);
        }
      }
      task = next;
    };
    let _ = self.sender.send(WorkerMessage::ChainFinished(tasks));
  }
}

/// Run initial tasks grouped by their respective `TaskType`.
pub async fn run_task_loop<Ctx: 'static>(
  ctx: &mut Ctx,
  main_tasks: Vec<Box<dyn Task<Ctx>>>,
  background_tasks: Vec<Box<dyn Task<Ctx>>>,
  on_error: impl FnOnce(&mut Ctx),
) -> Result<()> {
  let mut task_loop = TaskLoop::new();
  let result = task_loop.run(ctx, main_tasks, background_tasks).await;
  if let Err(error) = &result {
    // A failure in the writer must stop worker chains too.
    task_loop
      .worker_state
      .first_error
      .get_or_init(|| error.clone());
    // Release tasks waiting on the failed graph before waiting for loaders.
    // Do not schedule any further graph work from their completion results.
    on_error(ctx);
    while task_loop.pending_chains > 0 {
      task_loop.receive().await;
    }
  }
  result
}

#[cfg(test)]
mod test {
  use rspack_error::error;
  use rspack_tasks::within_compiler_context_for_testing;

  use super::*;

  #[derive(Default)]
  struct Context {
    call_sync_task_count: u32,
    max_sync_task_call: u32,
    sync_return_error: bool,
    async_return_error: bool,
  }

  #[derive(Debug)]
  struct SyncTask;
  #[async_trait::async_trait]
  impl Task<Context> for SyncTask {
    fn get_task_type(&self) -> TaskType {
      TaskType::Main
    }
    async fn main_run(self: Box<Self>, context: &mut Context) -> TaskResult<Context> {
      if context.sync_return_error {
        return Err(error!("throw sync error"));
      }

      let async_return_error = context.async_return_error;
      context.call_sync_task_count += 1;
      if context.call_sync_task_count < context.max_sync_task_call {
        return Ok(vec![
          Box::new(AsyncTask { async_return_error }),
          Box::new(AsyncTask { async_return_error }),
        ]);
      }
      Ok(vec![])
    }
  }

  #[derive(Debug)]
  struct AsyncTask {
    async_return_error: bool,
  }
  #[async_trait::async_trait]
  impl Task<Context> for AsyncTask {
    fn get_task_type(&self) -> TaskType {
      TaskType::Background
    }
    async fn background_run(self: Box<Self>) -> TaskResult<Context> {
      tokio::time::sleep(std::time::Duration::from_millis(10)).await;
      if self.async_return_error {
        Err(error!("throw async error"))
      } else {
        Ok(vec![Box::new(SyncTask)])
      }
    }
  }

  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn test_run_task_loop() {
    within_compiler_context_for_testing(async {
      let mut context = Context {
        call_sync_task_count: 0,
        max_sync_task_call: 4,
        sync_return_error: false,
        async_return_error: false,
      };
      let res = run_task_loop(
        &mut context,
        Vec::new(),
        vec![Box::new(AsyncTask {
          async_return_error: false,
        })],
        |_| {},
      )
      .await;
      assert!(res.is_ok(), "task loop should be run success");
      assert_eq!(context.call_sync_task_count, 7);

      let mut context = Context {
        call_sync_task_count: 0,
        max_sync_task_call: 4,
        sync_return_error: true,
        async_return_error: false,
      };
      let res = run_task_loop(
        &mut context,
        Vec::new(),
        vec![Box::new(AsyncTask {
          async_return_error: false,
        })],
        |_| {},
      )
      .await;
      assert!(
        format!("{res:?}").contains("throw sync error"),
        "should return sync error"
      );
      assert_eq!(context.call_sync_task_count, 0);

      let mut context = Context {
        call_sync_task_count: 0,
        max_sync_task_call: 4,
        sync_return_error: false,
        async_return_error: true,
      };
      let res = run_task_loop(
        &mut context,
        Vec::new(),
        vec![Box::new(AsyncTask {
          async_return_error: false,
        })],
        |_| {},
      )
      .await;
      assert!(
        format!("{res:?}").contains("throw async error"),
        "should return async error"
      );
      assert_eq!(context.call_sync_task_count, 1);
    })
    .await;
  }
}
