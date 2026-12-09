mod dispatcher;
mod subscription;
mod task;

use std::{cell::RefCell, sync::Arc};

pub(crate) use dispatcher::{
  WorkerThreadId, close_owner_dispatcher, compiler_pool_owner_slot, dispatcher_for_owner,
  ensure_compiler_thread_registered, is_live_compiler_thread, register_shared_host,
  resolve_pool_owner,
};
use napi::bindgen_prelude::*;
pub(crate) use subscription::JsTaskSubscription;
pub(crate) use task::{JsTask, LoaderTask};

use crate::js_helpers::{JsHelpers, register_worker_js_helpers};

thread_local! {
  // Keeps the per-worker-env subscription alive until env teardown.
  static WORKER_SUBSCRIPTION: RefCell<Option<Arc<JsTaskSubscription>>> = const { RefCell::new(None) };
}

#[napi]
pub fn subscribe_js_tasks(
  env: Env,
  owner_thread_id: u32,
  #[napi(
    ts_arg_type = "(task: { type: 'loader'; request: JsLoaderRunRequest; context: JsWorkerLoaderContext; getResolver: (options?: RawResolveOptionsWithDependencyType) => JsResolver; importModule: (request: string, layer: string | undefined, publicPath: JsFilename | undefined, baseUri: string | undefined, originalModule: string, originalModuleContext: string | undefined | null, callback: (err?: Error, res?: JsExecuteModuleResult) => void) => void; dispose: () => void }) => Promise<JsLoaderRunResult>"
  )]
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
    let worker = JsTaskSubscription::new_worker(&env, runner.raw(), dispatcher)?;
    let weak = Arc::downgrade(&worker);
    env.add_env_cleanup_hook((), move |_| {
      WORKER_SUBSCRIPTION.with(|slot| slot.borrow_mut().take());
      if let Some(worker) = weak.upgrade() {
        worker.cancel();
      }
    })?;
    *slot.borrow_mut() = Some(worker);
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
