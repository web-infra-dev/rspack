use std::{
  any::Any,
  fmt::Debug,
  sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
  },
};

use rspack_error::Result;
use smallvec::SmallVec;
use tokio::{
  sync::mpsc::{self, UnboundedReceiver, UnboundedSender},
  task,
};
use tracing::Instrument;

pub type TaskResult<Ctx> = Result<Vec<Box<dyn Task<Ctx>>>>;

/// A worker publishes at most one task for the graph writer.
pub type BackgroundResult<Ctx> = Result<Option<Box<dyn Task<Ctx>>>>;
/// Keep the single build following a successful factorization inline.
pub type Children<Ctx> = SmallVec<[Box<dyn Task<Ctx>>; 1]>;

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

  /// The worker publishes the result to the graph writer before spawning
  /// `children`. Each child must be a background task independent of Ctx.
  async fn background_run(self: Box<Self>, _children: &mut Children<Ctx>) -> BackgroundResult<Ctx> {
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
  spawned: usize,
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
    self.pending = self.pending - 1 + completion.spawned;
    completion.result
  }

  async fn run(&mut self, ctx: &mut Ctx, tasks: Vec<Box<dyn Task<Ctx>>>) -> Result<()> {
    // The channel already orders worker results. Only locally generated
    // main tasks need a stack, to finish each chain before the next result.
    let mut stack = Vec::new();
    for task in tasks {
      self.schedule(task, &mut stack);
    }
    stack.reverse();
    while !stack.is_empty() || self.pending > 0 {
      let next = if stack.is_empty() {
        self.receive().await?
      } else {
        stack.pop()
      };
      let Some(task) = next else { continue };
      debug_assert!(matches!(task.get_task_type(), TaskType::Main));
      for next in task.main_run(ctx).await?.into_iter().rev() {
        self.schedule(next, &mut stack);
      }
    }
    Ok(())
  }

  fn schedule(&mut self, task: Box<dyn Task<Ctx>>, stack: &mut Vec<Box<dyn Task<Ctx>>>) {
    match task.get_task_type() {
      TaskType::Main => stack.push(task),
      TaskType::Background => {
        self.pending += 1;
        spawn_worker(task, self.workers.clone());
      }
    }
  }
}

fn spawn_worker<Ctx: 'static>(mut task: Box<dyn Task<Ctx>>, workers: Arc<Workers<Ctx>>) {
  rspack_tasks::spawn_in_compiler_context(task::unconstrained(
    async move {
      loop {
        let mut children = Children::new();
        let result = if workers.cancelled.load(Ordering::Acquire) {
          Ok(None)
        } else {
          task.background_run(&mut children).await
        };
        if result.is_err() || workers.cancelled.load(Ordering::Acquire) {
          children.clear();
        }
        // Publish the parent and account for the entire batch before any child
        // can send a result. The FIFO receiver commits the parent first, even
        // if factorization completes before the graph writer runs.
        if workers
          .sender
          .send(Completion {
            result,
            spawned: children.len(),
          })
          .is_err()
        {
          return;
        }
        // Keep one continuation on this worker. A successful factorization
        // can start its build without another trip through the Tokio queue.
        let Some(next) = children.pop() else {
          return;
        };
        for child in children {
          debug_assert!(matches!(child.get_task_type(), TaskType::Background));
          spawn_worker(child, workers.clone());
        }
        debug_assert!(matches!(next.get_task_type(), TaskType::Background));
        task = next;
      }
    }
    .in_current_span(),
  ));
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
      _children: &mut Children<Context>,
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
