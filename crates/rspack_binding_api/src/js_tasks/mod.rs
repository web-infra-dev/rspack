mod dispatcher;
mod task;

use std::{cell::RefCell, sync::Arc};

use dispatcher::JsTaskDispatcher;
pub(crate) use dispatcher::{
  close_owner_dispatcher, dispatcher_for_owner, ensure_owner_dispatcher,
};
use napi::bindgen_prelude::*;
use rspack_napi::threadsafe_function::DynThreadsafeFunction;
pub(crate) use task::{JsTask, LoaderTask};
use tokio::sync::{oneshot, watch};

use crate::js_helpers::{JsHelpers, register_worker_js_helpers};

pub(crate) struct ImportLoopGuard(#[allow(dead_code)] oneshot::Sender<()>);

#[derive(Clone)]
struct WorkerSubscription {
  worker: DynThreadsafeFunction,
  dispatcher: Arc<JsTaskDispatcher>,
  cancel_tx: Arc<watch::Sender<bool>>,
}

impl WorkerSubscription {
  fn spawn_loop(&self, mut stop_rx: Option<oneshot::Receiver<()>>) {
    let sub = self.clone();
    rspack_napi::runtime::spawn(async move {
      let receiver = sub.dispatcher.subscribe_worker();
      let mut cancel_rx = sub.cancel_tx.subscribe();
      loop {
        let task = tokio::select! {
          biased;
          _ = cancel_rx.wait_for(|&cancelled| cancelled) => break,
          _ = async {
            match &mut stop_rx {
              Some(rx) => {
                let _ = rx.await;
              }
              None => std::future::pending::<()>().await,
            }
          } => break,
          task = receiver.recv() => match task {
            Some(task) => task,
            None => break,
          },
        };
        if *cancel_rx.borrow() {
          task.fail("JS task subscription has closed");
          break;
        }
        task.run(&sub.worker).await;
      }
    });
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
  #[napi(ts_arg_type = "(request: JsLoaderRunRequest) => Promise<JsLoaderRunResult>")]
  runner: Function<Unknown<'static>, Unknown<'static>>,
  helpers: JsHelpers<'_>,
) -> napi::Result<()> {
  // Separate WASI instances do not share the native task queue.
  if cfg!(target_family = "wasm") {
    return Err(napi::Error::from_reason(
      "Rule.use.parallel requires the native Rspack binding; separate WASI instances do not share the JS task queue",
    ));
  }
  rspack_napi::runtime::ensure_runtime(&env)?;
  register_worker_js_helpers(&env, helpers)?;
  WORKER_SUBSCRIPTION.with(|slot| {
    if slot.borrow().is_some() {
      return Ok(());
    }
    let dispatcher = dispatcher_for_owner(owner_thread_id)
      .ok_or_else(|| napi::Error::from_reason("Loader worker owner is unavailable"))?;
    let worker = unsafe { DynThreadsafeFunction::from_napi_value(env.raw(), runner.raw())? };
    let (cancel_tx, _cancel_rx) = watch::channel(false);
    let sub = WorkerSubscription {
      worker,
      dispatcher,
      cancel_tx: Arc::new(cancel_tx),
    };
    env.add_env_cleanup_hook((), |_| {
      if let Some(sub) = WORKER_SUBSCRIPTION.with(|slot| slot.borrow_mut().take()) {
        let _ = sub.cancel_tx.send(true);
      }
    })?;
    sub.spawn_loop(None);
    *slot.borrow_mut() = Some(sub);
    Ok(())
  })
}

#[napi]
pub fn ensure_js_task_pool(env: Env, owner_thread_id: u32) -> napi::Result<()> {
  ensure_owner_dispatcher(&env, owner_thread_id)
}

#[napi]
pub fn close_js_task_pool(owner_thread_id: u32) {
  if !cfg!(target_family = "wasm") {
    close_owner_dispatcher(owner_thread_id);
  }
}
