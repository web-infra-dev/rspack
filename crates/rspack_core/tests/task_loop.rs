use rspack_core::task_loop::{Task, TaskResult, TaskType, run_task_loop};
use rspack_error::error;
use rspack_tasks::within_compiler_context_for_testing;
use tokio::sync::oneshot::{self, Receiver, Sender};

#[derive(Debug)]
enum Step {
  PauseWriter(Receiver<()>),
  Succeed(Sender<()>),
  Fail(Receiver<()>, Sender<()>),
  SuccessHook,
}

#[async_trait::async_trait]
impl Task<()> for Step {
  fn get_task_type(&self) -> TaskType {
    match self {
      Self::PauseWriter(_) | Self::SuccessHook => TaskType::Main,
      Self::Succeed(_) | Self::Fail(..) => TaskType::Background,
    }
  }

  async fn main_run(self: Box<Self>, _: &mut ()) -> TaskResult<()> {
    match *self {
      Self::PauseWriter(resume) => {
        resume.await.expect("worker should resume the writer");
        Ok(vec![])
      }
      Self::SuccessHook => Err(error!("success hook masked the worker error")),
      _ => unreachable!(),
    }
  }

  async fn background_run(self: Box<Self>) -> TaskResult<()> {
    match *self {
      Self::Succeed(start_failure) => {
        start_failure.send(()).expect("failure task should be live");
        Ok(vec![Box::new(Self::SuccessHook)])
      }
      Self::Fail(start, resume) => {
        start.await.expect("success should be queued first");
        resume.send(()).expect("writer should be paused");
        Err(error!("worker failed"))
      }
      _ => unreachable!(),
    }
  }
}

#[tokio::test(flavor = "current_thread")]
async fn test_queued_worker_error_preempts_success_hook() {
  // Neither worker yields after sending its signal. On this runtime the
  // success and then the error are both published before the writer resumes.
  let (start_failure, start) = oneshot::channel();
  let (resume, paused) = oneshot::channel();
  let mut cleaned_up = false;
  let result = within_compiler_context_for_testing(run_task_loop(
    &mut (),
    vec![Box::new(Step::PauseWriter(paused))],
    vec![
      Box::new(Step::Succeed(start_failure)),
      Box::new(Step::Fail(start, resume)),
    ],
    |_| cleaned_up = true,
  ))
  .await;

  assert_eq!(
    result.expect_err("should fail").to_string(),
    "worker failed"
  );
  assert!(cleaned_up);
}
