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

pub type TaskResult<Ctx> = Result<Vec<Box<dyn Task<Ctx>>>>;

// Amortize spawning over a few sibling requests without serializing all the
// CPU work of a large import list on a single Tokio worker.
type Batch<Ctx> = SmallVec<[Box<dyn Task<Ctx>>; 4]>;

/// A background task publishes at most one result for the graph writer.
pub type BackgroundResult<Ctx> = Result<Option<Box<dyn Task<Ctx>>>>;
/// The worker can continue with one background task after publishing its result.
pub type Continuation<Ctx> = Option<Box<dyn Task<Ctx>>>;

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

  /// The writer receives this result before any result from `next`.
  async fn background_run(self: Box<Self>, _next: &mut Continuation<Ctx>) -> BackgroundResult<Ctx> {
    unreachable!();
  }
}

impl<Ctx: 'static> dyn Task<Ctx> {
  pub fn downcast_ref<T: Task<Ctx>>(&self) -> Option<&T> {
    (self as &dyn Any).downcast_ref()
  }
}

struct Completion<Ctx> {
  result: BackgroundResult<Ctx>,
  finished: bool,
}

struct Workers<Ctx> {
  sender: UnboundedSender<Completion<Ctx>>,
  cancelled: AtomicBool,
}

struct TaskLoop<Ctx> {
  workers: Arc<Workers<Ctx>>,
  receiver: UnboundedReceiver<Completion<Ctx>>,
  pending: usize,
}

impl<Ctx: 'static> TaskLoop<Ctx> {
  fn new() -> Self {
    let (sender, receiver) = mpsc::unbounded_channel();
    Self {
      workers: Arc::new(Workers {
        sender,
        cancelled: AtomicBool::new(false),
      }),
      receiver,
      pending: 0,
    }
  }

  async fn receive(&mut self) -> BackgroundResult<Ctx> {
    // A ready result should not consume Tokio's cooperative budget. Yielding
    // here can leave the only graph writer queued behind its own producers.
    let completion = match self.receiver.try_recv() {
      Ok(completion) => completion,
      Err(_) => self.receiver.recv().await.expect("task loop owns a sender"),
    };
    if completion.finished {
      self.pending -= 1;
    }
    completion.result
  }

  async fn run(&mut self, ctx: &mut Ctx, tasks: Vec<Box<dyn Task<Ctx>>>) -> Result<()> {
    // The channel already orders worker results. Only locally generated
    // main tasks need a stack, to finish each chain before the next result.
    let mut stack = Vec::new();
    self.schedule(tasks, &mut stack);
    while !stack.is_empty() || self.pending > 0 {
      let next = if stack.is_empty() {
        self.receive().await?
      } else {
        stack.pop()
      };
      let Some(task) = next else { continue };
      debug_assert!(matches!(task.get_task_type(), TaskType::Main));
      self.schedule(task.main_run(ctx).await?, &mut stack);
    }
    Ok(())
  }

  fn schedule(&mut self, tasks: Vec<Box<dyn Task<Ctx>>>, stack: &mut Vec<Box<dyn Task<Ctx>>>) {
    let mut batch = Batch::new();
    for task in tasks.into_iter().rev() {
      match task.get_task_type() {
        TaskType::Main => stack.push(task),
        TaskType::Background => {
          batch.push(task);
          if batch.len() == batch.inline_size() {
            self.spawn(std::mem::take(&mut batch));
          }
        }
      }
    }
    if !batch.is_empty() {
      self.spawn(batch);
    }
  }

  fn spawn(&mut self, mut batch: Batch<Ctx>) {
    self.pending += batch.len();
    let workers = self.workers.clone();
    rspack_tasks::spawn_in_compiler_context(task::unconstrained(
      async move {
        // Each chain publishes its own results immediately. A sibling can
        // wait for a loader without holding back the rest of the batch.
        if batch.len() == 1 {
          run_worker(batch.pop().expect("one task"), &workers).await;
        } else {
          join_all(batch.into_iter().map(|task| run_worker(task, &workers))).await;
        }
      }
      .in_current_span(),
    ));
  }
}

async fn run_worker<Ctx: 'static>(mut task: Box<dyn Task<Ctx>>, workers: &Workers<Ctx>) {
  loop {
    let mut next = None;
    let result = if workers.cancelled.load(Ordering::Acquire) {
      Ok(None)
    } else {
      task.background_run(&mut next).await
    };
    if result.is_err() {
      next = None;
    }
    // Count the whole chain once. Queue the edge before its build can
    // publish a result, so the writer always sees the edge first.
    let completion = Completion {
      result,
      finished: next.is_none(),
    };
    if workers.sender.send(completion).is_err() {
      return;
    }
    let Some(next) = next else { return };
    debug_assert!(matches!(next.get_task_type(), TaskType::Background));
    task = next;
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
    task_loop.workers.cancelled.store(true, Ordering::Release);
    on_error(ctx);
    while task_loop.pending > 0 {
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
    async fn background_run(
      self: Box<Self>,
      _next: &mut Continuation<Context>,
    ) -> BackgroundResult<Context> {
      tokio::time::sleep(std::time::Duration::from_millis(10)).await;
      if self.async_return_error {
        Err(error!("throw async error"))
      } else {
        Ok(Some(Box::new(SyncTask)))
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
