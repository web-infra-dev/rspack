use std::sync::{Arc, LazyLock, Mutex};

use async_channel::{Receiver, Sender};
use napi::Env;
use rustc_hash::FxHashMap;

use super::JsTask;

/// Node `worker_threads` thread id used to route loader tasks to their owner.
pub(crate) type WorkerThreadId = u32;

static DISPATCHERS_BY_OWNER: LazyLock<Mutex<FxHashMap<WorkerThreadId, Arc<JsTaskDispatcher>>>> =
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

pub(crate) fn ensure_owner_dispatcher(env: &Env, owner: WorkerThreadId) -> napi::Result<()> {
  if cfg!(target_family = "wasm") {
    return Ok(());
  }
  let existing = {
    let mut dispatchers = DISPATCHERS_BY_OWNER
      .lock()
      .expect("owner dispatchers lock poisoned");
    match dispatchers.entry(owner) {
      std::collections::hash_map::Entry::Vacant(entry) => {
        entry.insert(Arc::new(JsTaskDispatcher::new()));
        None
      }
      std::collections::hash_map::Entry::Occupied(entry) => Some(Arc::clone(entry.get())),
    }
  };
  if let Some(dispatcher) = existing {
    if dispatcher.is_closed() {
      return Err(napi::Error::from_reason("JS task pool is closed"));
    }
    return Ok(());
  }
  if let Err(error) = env.add_env_cleanup_hook((), move |_| {
    remove_and_close_owner_dispatcher(owner);
  }) {
    remove_and_close_owner_dispatcher(owner);
    return Err(error);
  }
  Ok(())
}

/// A receiver cannot close the shared channel or access its sender.
pub struct JsTaskReceiver {
  receiver: Receiver<JsTask>,
  state: Arc<Mutex<DispatcherState>>,
}

impl JsTaskReceiver {
  pub async fn recv(&self) -> Option<JsTask> {
    let task = self.receiver.recv().await.ok()?;
    let closed = self
      .state
      .lock()
      .expect("JS task queue lock poisoned")
      .closed;
    if closed {
      task.fail("JS task queue is closed");
      return None;
    }
    Some(task)
  }
}

#[derive(Default)]
struct DispatcherState {
  closed: bool,
  active_workers: usize,
  had_worker: bool,
}

pub struct JsTaskDispatcher {
  sender: Sender<JsTask>,
  receiver: Receiver<JsTask>,
  state: Arc<Mutex<DispatcherState>>,
}

impl JsTaskDispatcher {
  fn new() -> Self {
    let (sender, receiver) = async_channel::unbounded();
    Self {
      sender,
      receiver,
      state: Arc::new(Mutex::new(DispatcherState::default())),
    }
  }

  pub fn is_closed(&self) -> bool {
    self
      .state
      .lock()
      .expect("JS task queue lock poisoned")
      .closed
  }

  pub fn register_worker(&self) -> bool {
    let mut state = self.state.lock().expect("JS task queue lock poisoned");
    if state.closed {
      return false;
    }
    state.active_workers += 1;
    state.had_worker = true;
    true
  }

  pub fn unregister_worker(&self) {
    let mut state = self.state.lock().expect("JS task queue lock poisoned");
    state.active_workers = state.active_workers.saturating_sub(1);
    if state.active_workers == 0 {
      self.fail_queued_tasks("No parallel loader workers are available");
    }
  }

  pub fn subscribe_worker(&self) -> JsTaskReceiver {
    JsTaskReceiver {
      receiver: self.receiver.clone(),
      state: Arc::clone(&self.state),
    }
  }

  pub fn dispatch_worker(&self, task: JsTask) {
    let state = self.state.lock().expect("JS task queue lock poisoned");
    if state.closed {
      task.fail("JS task queue is closed");
      return;
    }
    if state.had_worker && state.active_workers == 0 {
      task.fail("No parallel loader workers are available");
      return;
    }
    if let Err(error) = self.sender.try_send(task) {
      error.into_inner().fail("JS task queue is closed");
    }
  }

  pub fn close(&self) {
    let mut state = self.state.lock().expect("JS task queue lock poisoned");
    state.closed = true;
    self.fail_queued_tasks("JS task queue is closed");
    self.sender.close();
  }

  fn fail_queued_tasks(&self, reason: &str) {
    while let Ok(task) = self.receiver.try_recv() {
      task.fail(reason);
    }
  }
}
