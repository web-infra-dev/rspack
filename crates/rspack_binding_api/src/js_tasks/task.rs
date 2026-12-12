use std::sync::Arc;

use rspack_core::{LoaderContext, RunnerContext};
use rspack_error::{Result, error};
use rspack_napi::threadsafe_function::DynThreadsafeFunction;
use tokio::sync::oneshot;

use crate::plugins::js_loader::{JsLoaderRunRequest, JsLoaderRunResult, WorkerLoaderContextData};

pub(crate) enum JsTask {
  Loader(LoaderTask),
}

impl JsTask {
  pub(super) async fn run(self, worker: &DynThreadsafeFunction) {
    match self {
      Self::Loader(task) => task.run(worker).await,
    }
  }

  pub(super) fn fail(self, message: &str) {
    match self {
      Self::Loader(task) => task.fail(message),
    }
  }
}

pub(crate) struct LoaderTask {
  request: JsLoaderRunRequest,
  result: oneshot::Sender<Result<JsLoaderRunResult>>,
}

impl LoaderTask {
  pub(crate) fn try_from_loader_context(
    loader_context: &mut LoaderContext<RunnerContext>,
    execution_span: std::ops::Range<usize>,
    compiler_thread_id: u32,
    worker_options: Option<&std::result::Result<Arc<[u8]>, String>>,
  ) -> Result<(Self, oneshot::Receiver<Result<JsLoaderRunResult>>)> {
    let options_serialized = match worker_options {
      Some(Ok(bytes)) => Some(Arc::clone(bytes)),
      Some(Err(err)) => return Err(error!("{err}")),
      None => None,
    };
    let worker_context = WorkerLoaderContextData {
      compiler_id: loader_context.context.compiler_id,
      compilation_id: loader_context.context.compilation_id,
      compiler_thread_id,
      options_serialized,
    };
    let request = JsLoaderRunRequest::try_from_loader_context(
      loader_context,
      execution_span,
      Some(worker_context),
      true,
    )?;
    let (result, reply) = oneshot::channel();
    Ok((Self { request, result }, reply))
  }

  async fn run(self, worker: &DynThreadsafeFunction) {
    let Self { request, result } = self;
    let outcome = worker.call_with_promise(request).await;
    let _ = result.send(outcome);
  }

  fn fail(self, message: &str) {
    let _ = self.result.send(Err(error!("{message}")));
  }
}
