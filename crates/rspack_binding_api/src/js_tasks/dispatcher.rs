use std::{
  cell::Cell,
  sync::{Arc, LazyLock, Mutex},
};

use async_channel::{Receiver, Sender};
use napi::Env;
use rustc_hash::{FxHashMap, FxHashSet};

use super::JsTask;

/// Node `worker_threads` thread id used to route loader tasks to their owner.
pub(crate) type WorkerThreadId = u32;

thread_local! {
  static COMPILER_THREAD_REGISTERED: Cell<bool> = const { Cell::new(false) };
}

static DISPATCHERS_BY_OWNER: LazyLock<Mutex<FxHashMap<WorkerThreadId, Arc<JsTaskDispatcher>>>> =
  LazyLock::new(Default::default);
static LIVE_COMPILER_THREADS: LazyLock<Mutex<FxHashSet<WorkerThreadId>>> =
  LazyLock::new(Default::default);

pub(crate) fn dispatcher_for_owner(owner: WorkerThreadId) -> Option<Arc<JsTaskDispatcher>> {
  DISPATCHERS_BY_OWNER
    .lock()
    .expect("owner dispatchers lock poisoned")
    .get(&owner)
    .cloned()
}

fn remove_and_close_owner_dispatcher(owner: WorkerThreadId) {
  let removed = DISPATCHERS_BY_OWNER
    .lock()
    .expect("owner dispatchers lock poisoned")
    .remove(&owner);
  if let Some(dispatcher) = removed {
    dispatcher.close();
  }
}

pub(crate) fn close_owner_dispatcher(owner: WorkerThreadId) {
  if let Some(dispatcher) = dispatcher_for_owner(owner) {
    dispatcher.close();
  }
}

pub(crate) fn ensure_compiler_thread_registered(
  env: &Env,
  thread_id: WorkerThreadId,
) -> napi::Result<()> {
  if cfg!(target_family = "wasm") || thread_id == 0 || COMPILER_THREAD_REGISTERED.with(Cell::get) {
    return Ok(());
  }
  LIVE_COMPILER_THREADS
    .lock()
    .expect("live compiler threads lock poisoned")
    .insert(thread_id);
  if let Err(error) = env.add_env_cleanup_hook((), move |_| {
    LIVE_COMPILER_THREADS
      .lock()
      .expect("live compiler threads lock poisoned")
      .remove(&thread_id);
  }) {
    LIVE_COMPILER_THREADS
      .lock()
      .expect("live compiler threads lock poisoned")
      .remove(&thread_id);
    return Err(error);
  }
  COMPILER_THREAD_REGISTERED.with(|registered| registered.set(true));
  Ok(())
}

pub(crate) fn is_live_compiler_thread(id: WorkerThreadId) -> bool {
  id == 0
    || LIVE_COMPILER_THREADS
      .lock()
      .expect("live compiler threads lock poisoned")
      .contains(&id)
}

pub(crate) fn register_shared_host(env: &Env) -> napi::Result<bool> {
  if cfg!(target_family = "wasm") {
    return Ok(false);
  }
  let had_fallback = {
    let mut dispatchers = DISPATCHERS_BY_OWNER
      .lock()
      .expect("owner dispatchers lock poisoned");
    if dispatchers.contains_key(&0) {
      return Ok(false);
    }
    let had_fallback = dispatchers.keys().any(|&id| id != 0);
    dispatchers.insert(0, Arc::new(JsTaskDispatcher::new()));
    had_fallback
  };
  if let Err(error) = env.add_env_cleanup_hook((), |_| {
    remove_and_close_owner_dispatcher(0);
  }) {
    remove_and_close_owner_dispatcher(0);
    return Err(error);
  }
  Ok(had_fallback)
}

pub(crate) fn resolve_pool_owner(
  env: &Env,
  thread_id: WorkerThreadId,
) -> napi::Result<WorkerThreadId> {
  if cfg!(target_family = "wasm") {
    return Ok(thread_id);
  }
  ensure_compiler_thread_registered(env, thread_id)?;
  let (owner, needs_cleanup) = {
    let mut dispatchers = DISPATCHERS_BY_OWNER
      .lock()
      .expect("owner dispatchers lock poisoned");
    if dispatchers.contains_key(&thread_id) {
      (thread_id, false)
    } else if thread_id != 0 && dispatchers.contains_key(&0) {
      (0, false)
    } else {
      dispatchers.insert(thread_id, Arc::new(JsTaskDispatcher::new()));
      (thread_id, true)
    }
  };
  if needs_cleanup
    && let Err(error) = env.add_env_cleanup_hook((), move |_| {
      remove_and_close_owner_dispatcher(owner);
    })
  {
    remove_and_close_owner_dispatcher(owner);
    return Err(error);
  }
  Ok(owner)
}

/// A receiver cannot close the shared channel or access its sender.
pub struct JsTaskReceiver(Receiver<JsTask>);

impl JsTaskReceiver {
  pub async fn recv(&self) -> Option<JsTask> {
    self.0.recv().await.ok()
  }
}

pub struct JsTaskDispatcher {
  sender: Sender<JsTask>,
  receiver: Receiver<JsTask>,
  closed: Mutex<bool>,
}

impl JsTaskDispatcher {
  fn new() -> Self {
    let (sender, receiver) = async_channel::unbounded();
    Self {
      sender,
      receiver,
      closed: Mutex::new(false),
    }
  }

  pub fn subscribe_worker(&self) -> JsTaskReceiver {
    JsTaskReceiver(self.receiver.clone())
  }

  pub fn dispatch_worker(&self, task: JsTask) {
    let closed = self.closed.lock().expect("JS task queue lock poisoned");
    if *closed {
      task.fail("No parallel loader workers are available");
      return;
    }
    if let Err(error) = self.sender.try_send(task) {
      error.into_inner().fail("JS task queue is closed");
    }
  }

  pub fn close(&self) {
    let mut closed = self.closed.lock().expect("JS task queue lock poisoned");
    *closed = true;
    while let Ok(task) = self.receiver.try_recv() {
      task.fail("No parallel loader workers are available");
    }
  }
}
