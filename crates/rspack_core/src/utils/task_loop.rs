use std::{
  any::Any,
  fmt::Debug,
  sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
  },
};

use futures::future::join_all;
use rspack_error::Result;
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

  /// A trailing background task may continue on the same worker once the
  /// preceding tasks have been queued for the main loop.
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
  /// The worker has more work to do after publishing these tasks.
  TasksReady(Vec<Box<dyn Task<Ctx>>>),
  /// Each chain reports one final result, including on cancellation.
  ChainFinished(TaskResult<Ctx>),
}

struct WorkerState<Ctx> {
  sender: UnboundedSender<WorkerMessage<Ctx>>,
  cancelled: AtomicBool,
}

const MAX_BATCH_SIZE: usize = 4;
type TaskBatch<Ctx> = SmallVec<[Box<dyn Task<Ctx>>; MAX_BATCH_SIZE]>;

struct TaskLoop<Ctx> {
  batching_threshold: usize,
  worker_state: Arc<WorkerState<Ctx>>,
  receiver: UnboundedReceiver<WorkerMessage<Ctx>>,
  pending_chains: usize,
}

impl<Ctx: 'static> TaskLoop<Ctx> {
  fn new() -> Self {
    let (sender, receiver) = mpsc::unbounded_channel();
    Self {
      batching_threshold: tokio::runtime::Handle::try_current()
        .map_or(1, |handle| handle.metrics().num_workers())
        * MAX_BATCH_SIZE,
      worker_state: Arc::new(WorkerState {
        sender,
        cancelled: AtomicBool::new(false),
      }),
      receiver,
      pending_chains: 0,
    }
  }

  async fn receive(&mut self) -> TaskResult<Ctx> {
    // A ready result should not consume Tokio's cooperative budget. Yielding
    // here can leave the only graph writer queued behind its own producers.
    let message = match self.receiver.try_recv() {
      Ok(message) => message,
      Err(_) => self.receiver.recv().await.expect("task loop owns a sender"),
    };
    match message {
      WorkerMessage::TasksReady(tasks) => Ok(tasks),
      WorkerMessage::ChainFinished(result) => {
        self.pending_chains -= 1;
        result
      }
    }
  }

  async fn run(&mut self, ctx: &mut Ctx, mut ready: Vec<Box<dyn Task<Ctx>>>) -> Result<()> {
    // The channel already orders worker results. Only locally generated
    // main tasks need a stack, to finish each chain before the next result.
    let mut main_tasks = Vec::new();
    loop {
      ready = if let Some(task) = self.schedule(ready, &mut main_tasks) {
        task.main_run(ctx).await?
      } else if self.pending_chains > 0 {
        self.receive().await?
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

    // A batch polls synchronous work serially. Keep siblings independent
    // until there is at least a full batch of outstanding work per worker.
    let mut batch = TaskBatch::new();
    for task in tasks.into_iter().rev() {
      match task.get_task_type() {
        TaskType::Main => main_tasks.push(task),
        TaskType::Background => {
          batch.push(task);
          if self.pending_chains < self.batching_threshold || batch.len() == MAX_BATCH_SIZE {
            self.spawn(std::mem::take(&mut batch));
          }
        }
      }
    }
    if !batch.is_empty() {
      self.spawn(batch);
    }
    main_tasks.pop()
  }

  fn spawn(&mut self, mut batch: TaskBatch<Ctx>) {
    self.pending_chains += batch.len();
    let worker_state = self.worker_state.clone();
    rspack_tasks::spawn_in_compiler_context(task::unconstrained(
      async move {
        if batch.len() == 1 {
          worker_state.run_chain(batch.pop().expect("one task")).await;
        } else {
          join_all(batch.into_iter().map(|task| worker_state.run_chain(task))).await;
        }
      }
      .in_current_span(),
    ));
  }
}

impl<Ctx: 'static> WorkerState<Ctx> {
  // Publish preceding tasks before continuing with the trailing background
  // task so the writer always sees a factorization before its build result.
  async fn run_chain(&self, mut task: Box<dyn Task<Ctx>>) {
    let result = loop {
      if self.cancelled.load(Ordering::Acquire) {
        break Ok(Vec::new());
      }
      let mut tasks = match task.background_run().await {
        Ok(tasks) => tasks,
        Err(error) => break Err(error),
      };
      let Some(next) = tasks.pop_if(|t| matches!(t.get_task_type(), TaskType::Background)) else {
        break Ok(tasks);
      };
      if !tasks.is_empty() && self.sender.send(WorkerMessage::TasksReady(tasks)).is_err() {
        return;
      }
      task = next;
    };
    let _ = self.sender.send(WorkerMessage::ChainFinished(result));
  }
}

pub async fn run_task_loop<Ctx: 'static>(
  ctx: &mut Ctx,
  init_tasks: Vec<Box<dyn Task<Ctx>>>,
  on_error: impl FnOnce(&mut Ctx),
) -> Result<()> {
  let mut task_loop = TaskLoop::new();
  let result = task_loop.run(ctx, init_tasks).await;
  if result.is_err() {
    // Release tasks waiting on the failed graph before waiting for loaders.
    // Do not schedule any further graph work from their completion results.
    task_loop
      .worker_state
      .cancelled
      .store(true, Ordering::Release);
    on_error(ctx);
    while task_loop.pending_chains > 0 {
      let _ = task_loop.receive().await;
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
