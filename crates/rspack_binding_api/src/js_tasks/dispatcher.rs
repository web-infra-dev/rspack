use std::{
  cell::Cell,
  sync::{
    Arc, LazyLock, Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
  },
};

use async_channel::{Receiver, Sender};
use napi::Env;
use rustc_hash::{FxHashMap, FxHashSet};

use super::JsTask;

/// Node `worker_threads` thread id used to route loader tasks to their owner.
pub(crate) type WorkerThreadId = u32;

thread_local! {
  // Bound on first parallel loader setup so an env never splits across local and shared pools.
  static COMPILER_POOL_OWNER: Arc<OnceLock<WorkerThreadId>> = Arc::new(OnceLock::new());
  static COMPILER_THREAD_REGISTERED: Cell<bool> = const { Cell::new(false) };
  static OWNER_CLEANUP_REGISTERED: Cell<bool> = const { Cell::new(false) };
  static SHARED_HOST_REGISTERED: Cell<bool> = const { Cell::new(false) };
}

static DISPATCHERS_BY_OWNER: LazyLock<Mutex<FxHashMap<WorkerThreadId, Arc<JsTaskDispatcher>>>> =
  LazyLock::new(Default::default);
static SHARED_HOST_ACTIVE: AtomicBool = AtomicBool::new(false);
static FALLBACK_POOL_USED: AtomicBool = AtomicBool::new(false);
static LIVE_COMPILER_THREADS: LazyLock<Mutex<FxHashSet<WorkerThreadId>>> =
  LazyLock::new(Default::default);

pub(crate) fn compiler_pool_owner_slot() -> Arc<OnceLock<WorkerThreadId>> {
  COMPILER_POOL_OWNER.with(Arc::clone)
}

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

pub(crate) fn ensure_owner_dispatcher(
  env: &Env,
  owner: WorkerThreadId,
) -> napi::Result<Arc<JsTaskDispatcher>> {
  let dispatcher = {
    let mut dispatchers = DISPATCHERS_BY_OWNER
      .lock()
      .expect("owner dispatchers lock poisoned");
    Arc::clone(
      dispatchers
        .entry(owner)
        .or_insert_with(|| Arc::new(JsTaskDispatcher::new())),
    )
  };
  let needs_cleanup = OWNER_CLEANUP_REGISTERED.with(|registered| {
    if registered.get() {
      false
    } else {
      registered.set(true);
      true
    }
  });
  if needs_cleanup
    && let Err(error) = env.add_env_cleanup_hook((), move |_| {
      remove_and_close_owner_dispatcher(owner);
    })
  {
    OWNER_CLEANUP_REGISTERED.with(|registered| registered.set(false));
    return Err(error);
  }
  Ok(dispatcher)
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
  if cfg!(target_family = "wasm")
    || SHARED_HOST_REGISTERED.with(|registered| {
      if registered.get() {
        true
      } else {
        registered.set(true);
        false
      }
    })
  {
    return Ok(false);
  }
  if let Err(error) = ensure_owner_dispatcher(env, 0) {
    SHARED_HOST_REGISTERED.with(|registered| registered.set(false));
    return Err(error);
  }
  COMPILER_POOL_OWNER.with(|slot| {
    let _ = slot.set(0);
  });
  SHARED_HOST_ACTIVE.store(true, Ordering::SeqCst);
  if let Err(error) = env.add_env_cleanup_hook((), |_| {
    SHARED_HOST_ACTIVE.store(false, Ordering::SeqCst);
    remove_and_close_owner_dispatcher(0);
  }) {
    SHARED_HOST_ACTIVE.store(false, Ordering::SeqCst);
    SHARED_HOST_REGISTERED.with(|registered| registered.set(false));
    return Err(error);
  }
  Ok(FALLBACK_POOL_USED.load(Ordering::SeqCst))
}

pub(crate) fn resolve_pool_owner(
  env: &Env,
  thread_id: WorkerThreadId,
  allow_shared: bool,
) -> napi::Result<WorkerThreadId> {
  if cfg!(target_family = "wasm") {
    return Ok(thread_id);
  }
  ensure_compiler_thread_registered(env, thread_id)?;
  COMPILER_POOL_OWNER.with(|slot| {
    if let Some(&owner) = slot.get() {
      return Ok(owner);
    }
    let owner = if thread_id == 0 {
      ensure_owner_dispatcher(env, 0)?;
      0
    } else if allow_shared && SHARED_HOST_ACTIVE.load(Ordering::SeqCst) {
      0
    } else {
      if allow_shared {
        FALLBACK_POOL_USED.store(true, Ordering::SeqCst);
      }
      ensure_owner_dispatcher(env, thread_id)?;
      thread_id
    };
    let _ = slot.set(owner);
    Ok(owner)
  })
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
