mod dispatcher;
mod task;

use std::{cell::RefCell, sync::Arc};

use dispatcher::JsTaskDispatcher;
pub(crate) use dispatcher::{
  WorkerThreadId, close_owner_dispatcher, compiler_pool_owner_slot, dispatcher_for_owner,
  ensure_compiler_thread_registered, is_live_compiler_thread, register_shared_host,
  resolve_pool_owner,
};
use napi::bindgen_prelude::*;
use rspack_napi::threadsafe_function::DynThreadsafeFunction;
pub use task::JsLoaderTask;
pub(crate) use task::{JsTask, LoaderTask};
use tokio_util::sync::{CancellationToken, DropGuard};

use crate::js_helpers::{JsHelpers, register_worker_js_helpers};

#[derive(Clone)]
struct WorkerSubscription {
  worker: DynThreadsafeFunction,
  dispatcher: Arc<JsTaskDispatcher>,
  cancel: CancellationToken,
}

impl WorkerSubscription {
  fn spawn_loop(&self, loop_cancel: CancellationToken) {
    let sub = self.clone();
    rspack_napi::runtime::spawn(async move {
      let receiver = sub.dispatcher.subscribe_worker();
      loop {
        let task = tokio::select! {
          biased;
          _ = loop_cancel.cancelled() => break,
          task = receiver.recv() => match task {
            Some(task) => task,
            None => break,
          },
        };
        if sub.cancel.is_cancelled() {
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

pub(super) fn is_worker_subscribed() -> bool {
  WORKER_SUBSCRIPTION.with(|slot| slot.borrow().is_some())
}

/// While JS awaits a recursive `importModule`, consume tasks on a temporary
/// serial loop. Dropping the returned guard stops future receives without
/// aborting work already delivered to JS.
pub(super) fn spawn_import_loop() -> napi::Result<DropGuard> {
  WORKER_SUBSCRIPTION.with(|slot| {
    let borrow = slot.borrow();
    let sub = borrow
      .as_ref()
      .ok_or_else(|| napi::Error::from_reason("Worker JS task subscription has closed"))?;
    let child = sub.cancel.child_token();
    let guard = child.clone().drop_guard();
    sub.spawn_loop(child);
    Ok(guard)
  })
}

#[napi]
pub fn subscribe_js_tasks(
  env: Env,
  owner_thread_id: u32,
  #[napi(ts_arg_type = "(task: JsLoaderTask) => Promise<JsLoaderRunResult>")] runner: Function<
    Unknown<'static>,
    Unknown<'static>,
  >,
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
    let sub = WorkerSubscription {
      worker,
      dispatcher,
      cancel: CancellationToken::new(),
    };
    env.add_env_cleanup_hook((), |_| {
      if let Some(sub) = WORKER_SUBSCRIPTION.with(|slot| slot.borrow_mut().take()) {
        sub.cancel.cancel();
      }
    })?;
    sub.spawn_loop(sub.cancel.clone());
    *slot.borrow_mut() = Some(sub);
    Ok(())
  })
}

#[napi]
pub fn close_js_task_pool(owner_thread_id: u32) {
  if !cfg!(target_family = "wasm") {
    close_owner_dispatcher(owner_thread_id);
  }
}

#[napi]
pub fn register_shared_js_task_pool(env: Env) -> napi::Result<bool> {
  register_shared_host(&env)
}

#[napi]
pub fn resolve_js_task_pool_owner(
  env: Env,
  thread_id: u32,
  allow_shared: bool,
) -> napi::Result<u32> {
  resolve_pool_owner(&env, thread_id, allow_shared)
}

#[napi]
pub fn is_compiler_thread_alive(thread_id: u32) -> bool {
  if cfg!(target_family = "wasm") {
    return true;
  }
  is_live_compiler_thread(thread_id)
}
