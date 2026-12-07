use std::sync::Arc;

use napi::{Env, bindgen_prelude::FromNapiValue, sys};
use rspack_napi::threadsafe_function::DynThreadsafeFunction;
use tokio_util::sync::{CancellationToken, DropGuard};

use super::dispatcher::JsTaskDispatcher;

#[derive(Clone)]
pub(crate) struct ImportScopeSpawner {
  worker: DynThreadsafeFunction,
  dispatcher: Arc<JsTaskDispatcher>,
  cancel: CancellationToken,
}

impl ImportScopeSpawner {
  pub(crate) fn is_cancelled(&self) -> bool {
    self.cancel.is_cancelled()
  }

  /// While JS awaits a recursive build, consume tasks on a temporary serial
  /// loop. Ending the scope cancels recv, not work already delivered to JS.
  pub(crate) fn begin_import(&self) -> napi::Result<DropGuard> {
    if self.cancel.is_cancelled() {
      return Err(napi::Error::from_reason(
        "Worker JS task subscription has closed",
      ));
    }
    let cancel = self.cancel.child_token();
    let guard = cancel.clone().drop_guard();
    let subscription_cancel = self.cancel.clone();
    let worker = self.worker.clone();
    let dispatcher = self.dispatcher.clone();
    rspack_napi::runtime::spawn(async move {
      receive_tasks(&worker, &dispatcher, &cancel, &subscription_cancel).await;
    });
    Ok(guard)
  }
}

/// Per-worker-env task receiver. The owning env creates it from the worker
/// callback and keeps it in a thread-local until the env is destroyed.
pub struct JsTaskSubscription {
  cancel: CancellationToken,
}

impl JsTaskSubscription {
  pub(super) fn new_worker(
    env: &Env,
    callback: sys::napi_value,
    dispatcher: Arc<JsTaskDispatcher>,
  ) -> napi::Result<Arc<Self>> {
    let worker = unsafe { DynThreadsafeFunction::from_napi_value(env.raw(), callback)? };
    let cancel = CancellationToken::new();
    let subscription = Arc::new(Self {
      cancel: cancel.clone(),
    });
    // Never retain subscription: its last owner's Drop must stop the loop.
    rspack_napi::runtime::spawn(async move {
      receive_tasks(&worker, &dispatcher, &cancel, &cancel).await;
    });
    Ok(subscription)
  }

  pub(crate) fn cancel(&self) {
    self.cancel.cancel();
  }
}

impl Drop for JsTaskSubscription {
  fn drop(&mut self) {
    self.cancel();
  }
}

/// Receive again only after asynchronous JS execution completes.
async fn receive_tasks(
  worker: &DynThreadsafeFunction,
  dispatcher: &Arc<JsTaskDispatcher>,
  cancel: &CancellationToken,
  subscription_cancel: &CancellationToken,
) {
  let receiver = dispatcher.subscribe_worker();
  loop {
    let task = tokio::select! {
      biased;
      _ = cancel.cancelled() => break,
      task = receiver.recv() => match task {
        Some(task) => task,
        None => break,
      },
    };
    if subscription_cancel.is_cancelled() {
      task.fail("JS task subscription has closed");
      break;
    }
    // Await the Promise even if receive is cancelled so the worker drops any
    // task-scoped state before the loader runner can resume.
    let import_spawner = ImportScopeSpawner {
      worker: worker.clone(),
      dispatcher: dispatcher.clone(),
      cancel: subscription_cancel.clone(),
    };
    task.run(worker, import_spawner).await;
  }
}
