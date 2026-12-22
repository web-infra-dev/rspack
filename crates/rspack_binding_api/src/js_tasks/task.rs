use std::{
  future::{Future, poll_fn},
  pin::pin,
  sync::Arc,
  task::Poll,
};

use napi::bindgen_prelude::FromNapiValue;
use napi_derive::napi;
use rspack_core::{LoaderContext, RunnerContext};
use rspack_error::{Result, error};
use rspack_napi::threadsafe_function::DynThreadsafeFunction;
use tokio::sync::{oneshot, watch};

use crate::plugins::{
  JsSwcNextResolvePlanRequest, JsSwcNextRunPassRequest,
  js_loader::{JsLoaderRunRequest, JsLoaderRunResult, WorkerLoaderContextData},
};

#[napi(object_from_js = false)]
pub enum JsTask {
  Loader {
    request: JsLoaderRunRequest,
  },
  SwcNextResolvePlan {
    request: JsSwcNextResolvePlanRequest,
  },
  SwcNextRunPass {
    request: JsSwcNextRunPassRequest,
  },
}

impl JsTask {
  pub(crate) fn try_from_loader_context(
    loader_context: &mut LoaderContext<RunnerContext>,
    execution_span: std::ops::Range<usize>,
    compiler_thread_id: u32,
    worker_options: Option<&Arc<[u8]>>,
  ) -> Result<(Self, oneshot::Receiver<Result<JsLoaderRunResult>>)> {
    let (result, reply) = oneshot::channel();
    let worker_context = WorkerLoaderContextData {
      compiler_id: loader_context.context.compiler_id(),
      compilation_id: loader_context.context.compilation_id(),
      compiler_thread_id,
      options_serialized: worker_options.cloned(),
      result: Some(result),
    };
    let request = JsLoaderRunRequest::try_from_loader_context(
      loader_context,
      execution_span,
      Some(worker_context),
      true,
    )?;
    Ok((Self::Loader { request }, reply))
  }

  async fn call_worker<Res>(
    self,
    worker: &DynThreadsafeFunction,
    cancel_rx: &mut watch::Receiver<bool>,
    result: oneshot::Sender<Result<Res>>,
  ) -> bool
  where
    Res: 'static + Send + FromNapiValue,
  {
    let outcome = if *cancel_rx.borrow() {
      None
    } else {
      let mut cancel = pin!(cancel_rx.changed());
      let mut call = pin!(worker.call_with_promise::<Self, Res>(self));
      poll_fn(|cx| {
        if cancel.as_mut().poll(cx).is_ready() {
          return Poll::Ready(None);
        }
        call.as_mut().poll(cx).map(Some)
      })
      .await
    };
    match outcome {
      Some(outcome) => {
        let _ = result.send(outcome);
        false
      }
      None => {
        let _ = result.send(Err(error!("JS task worker exited before completing task")));
        true
      }
    }
  }

  /// Runs the task on `worker`, returning `true` if `cancel_rx` observed
  /// worker teardown while awaiting the runner so the loop can stop.
  pub(super) async fn run(
    self,
    worker: &DynThreadsafeFunction,
    cancel_rx: &mut watch::Receiver<bool>,
  ) -> bool {
    match self {
      Self::Loader { mut request } => {
        let result = request
          .context
          .take_worker_result()
          .expect("loader task is missing result channel");
        Self::Loader { request }
          .call_worker(worker, cancel_rx, result)
          .await
      }
      Self::SwcNextResolvePlan { mut request } => {
        let result = request
          .take_result()
          .expect("swc-next resolve plan task is missing result channel");
        Self::SwcNextResolvePlan { request }
          .call_worker(worker, cancel_rx, result)
          .await
      }
      Self::SwcNextRunPass { mut request } => {
        let result = request
          .take_result()
          .expect("swc-next run pass task is missing result channel");
        Self::SwcNextRunPass { request }
          .call_worker(worker, cancel_rx, result)
          .await
      }
    }
  }

  pub(super) fn fail(self, message: &str) {
    match self {
      Self::Loader { mut request } => {
        if let Some(result) = request.context.take_worker_result() {
          let _ = result.send(Err(error!("{message}")));
        }
      }
      Self::SwcNextResolvePlan { mut request } => {
        if let Some(result) = request.take_result() {
          let _ = result.send(Err(error!("{message}")));
        }
      }
      Self::SwcNextRunPass { mut request } => {
        if let Some(result) = request.take_result() {
          let _ = result.send(Err(error!("{message}")));
        }
      }
    }
  }
}
