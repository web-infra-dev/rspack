use std::{
  cell::Cell,
  collections::HashSet,
  sync::{
    Arc, LazyLock, Mutex, OnceLock, Weak,
    atomic::{AtomicBool, Ordering},
  },
};

use async_channel::{Receiver, Sender};
use rustc_hash::{FxHashMap, FxHashSet};

use super::JsTask;

/// Node `worker_threads` thread id used to route loader tasks to their owner.
pub(crate) type WorkerThreadId = u32;

thread_local! {
  // One queue per JS env thread; local compilers and host pools on that env share it.
  static JS_TASK_DISPATCHER: Arc<JsTaskDispatcher> = Arc::new(JsTaskDispatcher::new());
  // Bound on first parallel loader setup so an env never splits across local and shared pools.
  static COMPILER_DISPATCHER_SLOT: Arc<OnceLock<Arc<JsTaskDispatcher>>> = Arc::new(OnceLock::new());
  static USES_SHARED_POOL: Cell<Option<bool>> = const { Cell::new(None) };
}

pub(crate) fn js_task_dispatcher() -> Arc<JsTaskDispatcher> {
  JS_TASK_DISPATCHER.with(Arc::clone)
}

pub(crate) fn compiler_dispatcher_slot() -> Arc<OnceLock<Arc<JsTaskDispatcher>>> {
  COMPILER_DISPATCHER_SLOT.with(Arc::clone)
}

/// Worker envs cannot read the owner env's thread-local queue. The main env
/// registers each worker thread id here so its subscription can attach to the
/// owning queue. This is lookup-only state: multiple owners may coexist.
static WORKER_DISPATCHERS: LazyLock<Mutex<FxHashMap<WorkerThreadId, Weak<JsTaskDispatcher>>>> =
  LazyLock::new(Default::default);
static SHARED_DISPATCHER: LazyLock<Mutex<Option<Weak<JsTaskDispatcher>>>> =
  LazyLock::new(Default::default);
static FALLBACK_POOL_USED: AtomicBool = AtomicBool::new(false);
static LIVE_COMPILER_THREADS: LazyLock<Mutex<FxHashSet<WorkerThreadId>>> =
  LazyLock::new(Default::default);

pub(crate) fn register_shared_dispatcher() -> bool {
  let dispatcher = js_task_dispatcher();
  COMPILER_DISPATCHER_SLOT.with(|slot| {
    let _ = slot.set(dispatcher.clone());
  });
  USES_SHARED_POOL.with(|uses_shared| uses_shared.set(Some(false)));
  *SHARED_DISPATCHER
    .lock()
    .expect("shared dispatcher lock poisoned") = Some(Arc::downgrade(&dispatcher));
  FALLBACK_POOL_USED.load(Ordering::Acquire)
}

pub(crate) fn unregister_shared_dispatcher() {
  *SHARED_DISPATCHER
    .lock()
    .expect("shared dispatcher lock poisoned") = None;
}

pub(crate) fn bind_compiler_dispatcher(is_main_thread: bool) -> bool {
  if let Some(uses_shared) = USES_SHARED_POOL.with(Cell::get) {
    return uses_shared;
  }
  let shared = (!is_main_thread)
    .then(|| {
      SHARED_DISPATCHER
        .lock()
        .expect("shared dispatcher lock poisoned")
        .as_ref()
        .and_then(Weak::upgrade)
    })
    .flatten();
  if let Some(dispatcher) = shared {
    COMPILER_DISPATCHER_SLOT.with(|slot| {
      let _ = slot.set(dispatcher);
    });
    USES_SHARED_POOL.with(|uses_shared| uses_shared.set(Some(true)));
    true
  } else {
    let dispatcher = js_task_dispatcher();
    COMPILER_DISPATCHER_SLOT.with(|slot| {
      let _ = slot.set(dispatcher);
    });
    USES_SHARED_POOL.with(|uses_shared| uses_shared.set(Some(false)));
    if !is_main_thread {
      FALLBACK_POOL_USED.store(true, Ordering::Release);
    }
    false
  }
}

pub(crate) fn register_live_compiler_thread(id: WorkerThreadId) {
  LIVE_COMPILER_THREADS
    .lock()
    .expect("live compiler threads lock poisoned")
    .insert(id);
}

pub(crate) fn unregister_live_compiler_thread(id: WorkerThreadId) {
  LIVE_COMPILER_THREADS
    .lock()
    .expect("live compiler threads lock poisoned")
    .remove(&id);
}

pub(crate) fn is_live_compiler_thread(id: WorkerThreadId) -> bool {
  id == 0
    || LIVE_COMPILER_THREADS
      .lock()
      .expect("live compiler threads lock poisoned")
      .contains(&id)
}

pub(crate) fn is_worker_dispatcher_registered(id: WorkerThreadId) -> bool {
  worker_dispatcher(id).is_some()
}

pub(crate) fn register_worker_dispatcher(id: WorkerThreadId, dispatcher: &Arc<JsTaskDispatcher>) {
  WORKER_DISPATCHERS
    .lock()
    .expect("worker dispatchers lock poisoned")
    .insert(id, Arc::downgrade(dispatcher));
}

pub(crate) fn worker_dispatcher(id: WorkerThreadId) -> Option<Arc<JsTaskDispatcher>> {
  WORKER_DISPATCHERS
    .lock()
    .expect("worker dispatchers lock poisoned")
    .get(&id)
    .and_then(Weak::upgrade)
}

pub(crate) fn unregister_worker_dispatcher(id: u32) {
  WORKER_DISPATCHERS
    .lock()
    .expect("worker dispatchers lock poisoned")
    .remove(&id);
}

struct TaskQueue {
  sender: Sender<JsTask>,
  receiver: Receiver<JsTask>,
}

impl TaskQueue {
  fn new() -> Self {
    let (sender, receiver) = async_channel::unbounded();
    Self { sender, receiver }
  }

  fn dispatch(&self, task: JsTask) {
    if let Err(error) = self.sender.try_send(task) {
      error.into_inner().fail("JS task queue is closed");
    }
  }

  fn subscribe(&self) -> JsTaskReceiver {
    JsTaskReceiver(self.receiver.clone())
  }
}

/// A receiver cannot close the shared channel or access its sender.
pub struct JsTaskReceiver(Receiver<JsTask>);

impl JsTaskReceiver {
  pub async fn recv(&self) -> JsTask {
    self
      .0
      .recv()
      .await
      .expect("global JS task queues remain open")
  }
}

pub struct JsTaskDispatcher {
  worker: TaskQueue,
  workers: Mutex<HashSet<WorkerThreadId>>,
}

impl JsTaskDispatcher {
  fn new() -> Self {
    Self {
      worker: TaskQueue::new(),
      workers: Mutex::new(HashSet::new()),
    }
  }

  pub fn subscribe_worker(&self) -> JsTaskReceiver {
    self.worker.subscribe()
  }

  pub fn dispatch_worker(&self, task: JsTask) {
    let workers = self.workers.lock().expect("JS task workers lock poisoned");
    if workers.is_empty() {
      task.fail("No parallel loader workers are available");
    } else {
      self.worker.dispatch(task);
    }
  }

  pub fn register_worker(&self, id: WorkerThreadId) {
    self
      .workers
      .lock()
      .expect("JS task workers lock poisoned")
      .insert(id);
  }

  /// Retire an exited worker or a failed startup slot. Registration, enqueue and
  /// draining the last consumer's queue use the same lock.
  pub fn stop_worker(&self, id: WorkerThreadId) {
    let mut workers = self.workers.lock().expect("JS task workers lock poisoned");
    workers.remove(&id);
    if workers.is_empty() {
      while let Ok(task) = self.worker.receiver.try_recv() {
        task.fail("No parallel loader workers are available");
      }
    }
  }
}
