mod dispatcher;
mod task;

use std::{
  cell::RefCell,
  future::{Future, poll_fn},
  pin::{Pin, pin},
  sync::Arc,
  task::Poll,
};

use dispatcher::JsTaskDispatcher;
pub(crate) use dispatcher::{
  close_owner_dispatcher, dispatcher_for_owner, ensure_owner_dispatcher,
};
use napi::bindgen_prelude::*;
use rspack_napi::threadsafe_function::DynThreadsafeFunction;
pub use task::JsTask;
use tokio::sync::{oneshot, watch};

use crate::js_helpers::{JsHelpers, register_worker_js_helpers};

pub(crate) struct ImportLoopGuard(#[allow(dead_code)] oneshot::Sender<()>);

#[derive(Clone)]
struct WorkerSubscription {
  worker: DynThreadsafeFunction,
  dispatcher: Arc<JsTaskDispatcher>,
  // Transitions from `false` to `true` at most once during env teardown.
  cancel_tx: Arc<watch::Sender<bool>>,
}

impl WorkerSubscription {
  fn spawn_loop(&self, mut stop_rx: Option<oneshot::Receiver<()>>) {
    let sub = self.clone();
    let mut cancel_rx = self.cancel_tx.subscribe();
    let fut: Pin<Box<dyn Future<Output = ()> + Send + 'static>> = Box::pin(async move {
      let receiver = sub.dispatcher.subscribe_worker();
      loop {
        if *cancel_rx.borrow() {
          break;
        }
        let task = {
          let mut cancel = pin!(cancel_rx.changed());
          let mut recv = pin!(receiver.recv());
          poll_fn(|cx| {
            if cancel.as_mut().poll(cx).is_ready() {
              return Poll::Ready(None);
            }
            if let Some(rx) = stop_rx.as_mut()
              && Pin::new(rx).poll(cx).is_ready()
            {
              return Poll::Ready(None);
            }
            recv.as_mut().poll(cx)
          })
          .await
        };
        let Some(task) = task else {
          break;
        };
        if *cancel_rx.borrow() {
          task.fail("JS task subscription has closed");
          break;
        }
        if task.run(&sub.worker, &mut cancel_rx).await {
          break;
        }
      }
    });
    rspack_napi::runtime::spawn(fut);
  }
}

thread_local! {
  // Keeps the per-worker-env subscription alive until env teardown.
  static WORKER_SUBSCRIPTION: RefCell<Option<WorkerSubscription>> = const { RefCell::new(None) };
}

pub(crate) fn is_worker_subscribed() -> bool {
  WORKER_SUBSCRIPTION.with(|slot| slot.borrow().is_some())
}

/// While JS awaits a recursive `importModule`, consume tasks on a temporary
/// serial loop. Dropping the returned guard stops future receives without
/// aborting work already delivered to JS.
pub(crate) fn spawn_import_loop() -> napi::Result<ImportLoopGuard> {
  WORKER_SUBSCRIPTION.with(|slot| {
    let borrow = slot.borrow();
    let sub = borrow
      .as_ref()
      .ok_or_else(|| napi::Error::from_reason("Worker JS task subscription has closed"))?;
    let (stop_tx, stop_rx) = oneshot::channel();
    sub.spawn_loop(Some(stop_rx));
    Ok(ImportLoopGuard(stop_tx))
  })
}

#[napi]
pub fn subscribe_js_tasks(
  env: Env,
  owner_thread_id: u32,
  #[napi(ts_arg_type = "(task: JsTask) => Promise<unknown>")] runner: Function<
    Unknown<'static>,
    Unknown<'static>,
  >,
  helpers: JsHelpers<'_>,
) -> napi::Result<()> {
  // Separate WASI instances do not share the native task queue.
  if cfg!(target_family = "wasm") {
    return Err(napi::Error::from_reason(
      "JS task workers require the native Rspack binding; separate WASI instances do not share the JS task queue",
    ));
  }
  rspack_napi::runtime::ensure_runtime(&env)?;
  register_worker_js_helpers(&env, helpers)?;
  WORKER_SUBSCRIPTION.with(|slot| {
    if slot.borrow().is_some() {
      return Ok(());
    }
    let dispatcher = dispatcher_for_owner(owner_thread_id)
      .ok_or_else(|| napi::Error::from_reason("JS task worker owner is unavailable"))?;
    let worker = unsafe { DynThreadsafeFunction::from_napi_value(env.raw(), runner.raw())? };
    if !dispatcher.register_worker() {
      return Err(napi::Error::from_reason("JS task queue is closed"));
    }
    let cancel_tx = watch::Sender::new(false);
    let sub = WorkerSubscription {
      worker,
      dispatcher: Arc::clone(&dispatcher),
      cancel_tx: Arc::new(cancel_tx),
    };
    if let Err(error) = env.add_env_cleanup_hook((), |_| {
      if let Some(sub) = WORKER_SUBSCRIPTION.with(|slot| slot.borrow_mut().take()) {
        sub.cancel_tx.send_replace(true);
        sub.dispatcher.unregister_worker();
      }
    }) {
      dispatcher.unregister_worker();
      return Err(error);
    }
    sub.spawn_loop(None);
    *slot.borrow_mut() = Some(sub);
    Ok(())
  })
}

#[napi]
pub fn ensure_js_task_pool(env: Env, owner_thread_id: u32) -> napi::Result<()> {
  ensure_owner_dispatcher(&env, owner_thread_id)
}

#[napi(ts_return_type = "Promise<Buffer>")]
pub fn run_js_call_task<'env>(
  env: &'env Env,
  owner_thread_id: u32,
  module: String,
  method: String,
  args: BufferSlice<'_>,
) -> napi::Result<PromiseRaw<'env, Buffer>> {
  let dispatcher = dispatcher_for_owner(owner_thread_id)
    .ok_or_else(|| napi::Error::from_reason("JS task pool is unavailable"))?;
  let (task, reply) = JsTask::from_call(module, method, args.to_vec());
  dispatcher.dispatch_worker(task);
  rspack_napi::runtime::promise_from_future(env, async move {
    let result = reply
      .await
      .map_err(|_| napi::Error::from_reason("JS task was cancelled"))?
      .map_err(|error| napi::Error::from_reason(error.to_string()))?;
    Ok(result.0.into())
  })
}

#[napi]
pub fn close_js_task_pool(owner_thread_id: u32) {
  if !cfg!(target_family = "wasm") {
    close_owner_dispatcher(owner_thread_id);
  }
}
