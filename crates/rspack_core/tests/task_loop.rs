use rspack_core::task_loop::{Task, TaskResult, TaskType, run_task_loop};
use rspack_error::error;
use rspack_tasks::within_compiler_context_for_testing;
use tokio::{
  sync::oneshot::{self, Receiver, Sender},
  time::{Duration, timeout},
};

#[derive(Debug)]
enum Step {
  PauseWriter(Receiver<()>),
  Publish {
    started: Sender<()>,
    resume: Option<Receiver<()>>,
    tasks: Vec<Box<dyn Task<()>>>,
  },
  Signal(Sender<()>),
  Fail(Receiver<()>, Sender<()>),
  SuccessHook,
}

#[async_trait::async_trait]
impl Task<()> for Step {
  fn get_task_type(&self) -> TaskType {
    match self {
      Self::PauseWriter(_) | Self::SuccessHook => TaskType::Main,
      Self::Publish { .. } | Self::Signal(_) | Self::Fail(..) => TaskType::Background,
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
      Self::Publish {
        started,
        resume,
        tasks,
      } => {
        started.send(()).expect("start should be observed");
        if let Some(resume) = resume {
          resume.await.expect("worker should be released");
        }
        Ok(tasks)
      }
      Self::Signal(signal) => {
        signal.send(()).expect("signal should be observed");
        Ok(vec![])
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
      Box::new(Step::Publish {
        started: start_failure,
        resume: None,
        tasks: vec![Box::new(Step::SuccessHook)],
      }),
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

#[tokio::test(flavor = "current_thread")]
async fn test_writer_can_wait_for_background_sibling() {
  let (resume, paused) = oneshot::channel();
  let (signal, wait) = oneshot::channel();
  let (other, mut finished) = oneshot::channel();
  let mut ctx = ();
  // The worker publishes both tasks before the writer resumes. The first
  // one must run even while the writer waits instead of reading messages.
  let result = within_compiler_context_for_testing(run_task_loop(
    &mut ctx,
    vec![
      Box::new(Step::PauseWriter(paused)),
      Box::new(Step::PauseWriter(wait)),
    ],
    vec![Box::new(Step::Publish {
      started: resume,
      resume: None,
      tasks: vec![
        Box::new(Step::Signal(signal)),
        Box::new(Step::Signal(other)),
      ],
    })],
    |_| {},
  ));
  timeout(Duration::from_secs(5), result)
    .await
    .expect("background sibling stalled behind the writer")
    .expect("task loop should succeed");
  finished.try_recv().expect("both tasks should have run");
}

#[tokio::test(flavor = "current_thread")]
async fn test_dropping_loop_stops_background_continuation() {
  let (started, running) = oneshot::channel();
  let (release, paused) = oneshot::channel();
  let (signal, ran) = oneshot::channel();
  let mut ctx = ();
  let mut task_loop = Box::pin(within_compiler_context_for_testing(run_task_loop(
    &mut ctx,
    vec![],
    vec![Box::new(Step::Publish {
      started,
      resume: Some(paused),
      tasks: vec![Box::new(Step::Signal(signal))],
    })],
    |_| {},
  )));
  tokio::select! {
    _ = &mut task_loop => panic!("worker should still be paused"),
    result = running => result.expect("worker should start"),
  }
  drop(task_loop);
  release.send(()).expect("in-flight task should finish");
  assert!(ran.await.is_err(), "continuation should have been dropped");
}
