use std::{cmp::Reverse, collections::BinaryHeap, time::Duration};

use rspack_paths::InternedPath;
use rspack_util::fx_hash::FxHashMap;
use slotmap::SlotMap;
use tokio::{
  sync::mpsc,
  task::JoinHandle,
  time::{Instant, sleep_until},
};

use super::{WatchEventSource, WatchPlanError};
use crate::{
  graph::{DirId, EngineMsg, OsWatchId, WeakEngineTx},
  paths::normalize_dir_path,
};

const COMPACT_MIN_HEAP_LEN: usize = 64;

enum PollCmd {
  Arm { dir_id: DirId, deadline: Instant },
  Cancel { dir_id: DirId },
  Shutdown,
}

#[derive(Default)]
struct PollHeap {
  next_token: u64,
  active: FxHashMap<DirId, (Instant, u64)>,
  heap: BinaryHeap<Reverse<(Instant, u64, DirId)>>,
}

impl PollHeap {
  fn apply(&mut self, cmd: PollCmd) -> bool {
    match cmd {
      PollCmd::Arm { dir_id, deadline } => {
        let token = self.next_token;
        self.next_token = self.next_token.wrapping_add(1);
        self.active.insert(dir_id, (deadline, token));
        self.heap.push(Reverse((deadline, token, dir_id)));
        self.maybe_compact();
        true
      }
      PollCmd::Cancel { dir_id } => {
        if self.active.remove(&dir_id).is_some() {
          self.maybe_compact();
        }
        true
      }
      PollCmd::Shutdown => false,
    }
  }

  fn pop_due(&mut self, now: Instant) -> Vec<DirId> {
    let mut due = Vec::new();
    while let Some(&Reverse((deadline, token, dir_id))) = self.heap.peek() {
      if self.active.get(&dir_id) != Some(&(deadline, token)) {
        self.heap.pop();
        continue;
      }
      if deadline > now {
        break;
      }
      self.heap.pop();
      self.active.remove(&dir_id);
      due.push(dir_id);
    }
    due
  }

  fn peek_next_deadline(&mut self) -> Option<Instant> {
    while let Some(&Reverse((deadline, token, dir_id))) = self.heap.peek() {
      if self.active.get(&dir_id) == Some(&(deadline, token)) {
        return Some(deadline);
      }
      self.heap.pop();
    }
    None
  }

  fn maybe_compact(&mut self) {
    let threshold = self
      .active
      .len()
      .saturating_mul(2)
      .max(COMPACT_MIN_HEAP_LEN);
    if self.heap.len() <= threshold {
      return;
    }
    self.heap.clear();
    self.heap.extend(
      self
        .active
        .iter()
        .map(|(&dir_id, &(deadline, token))| Reverse((deadline, token, dir_id))),
    );
  }
}

async fn run_poll_driver(mut cmd_rx: mpsc::UnboundedReceiver<PollCmd>, engine_tx: WeakEngineTx) {
  let mut state = PollHeap::default();
  let sleep = sleep_until(Instant::now());
  tokio::pin!(sleep);
  let mut armed_deadline: Option<Instant> = None;

  loop {
    while let Ok(cmd) = cmd_rx.try_recv() {
      if !state.apply(cmd) {
        return;
      }
    }

    let now = Instant::now();
    for dir_id in state.pop_due(now) {
      engine_tx.send(EngineMsg::PollTick { dir_id });
    }

    if let Some(deadline) = state.peek_next_deadline() {
      if armed_deadline != Some(deadline) {
        sleep.as_mut().reset(deadline);
        armed_deadline = Some(deadline);
      }
      tokio::select! {
        biased;
        maybe_cmd = cmd_rx.recv() => {
          match maybe_cmd {
            Some(cmd) => {
              if !state.apply(cmd) {
                return;
              }
            }
            None => return,
          }
        }
        () = &mut sleep => {
          armed_deadline = None;
          let fired_now = Instant::now().max(deadline);
          for dir_id in state.pop_due(fired_now) {
            engine_tx.send(EngineMsg::PollTick { dir_id });
          }
        }
      }
    } else {
      armed_deadline = None;
      match cmd_rx.recv().await {
        Some(cmd) => {
          if !state.apply(cmd) {
            return;
          }
        }
        None => return,
      }
    }
  }
}

struct PollDriverHandle {
  cmd_tx: mpsc::UnboundedSender<PollCmd>,
  task: JoinHandle<()>,
}

impl PollDriverHandle {
  fn spawn(engine_tx: WeakEngineTx) -> Self {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(run_poll_driver(cmd_rx, engine_tx));
    Self { cmd_tx, task }
  }

  fn send(&self, cmd: PollCmd) {
    let _ = self.cmd_tx.send(cmd);
  }

  fn shutdown(self) {
    let _ = self.cmd_tx.send(PollCmd::Shutdown);
    self.task.abort();
  }
}

/// Min-heap polling event source enabled when `FsWatcherOptions::poll_interval` is set.
///
/// Tracks per-directory fixed-delay deadlines inside a single background task and min-heap,
/// re-arming each directory after its scan finishes without spawning a task per directory.
pub(crate) struct PollEventSource {
  interval: Duration,
  engine_tx: WeakEngineTx,
  entries: SlotMap<OsWatchId, (DirId, InternedPath)>,
  dir_to_watch: FxHashMap<DirId, OsWatchId>,
  driver: Option<PollDriverHandle>,
}

impl PollEventSource {
  pub(crate) fn new(interval: Duration, engine_tx: WeakEngineTx) -> Self {
    Self {
      interval,
      engine_tx,
      entries: SlotMap::with_key(),
      dir_to_watch: FxHashMap::default(),
      driver: None,
    }
  }

  fn ensure_driver(&mut self) -> &PollDriverHandle {
    let engine_tx = self.engine_tx.clone();
    self
      .driver
      .get_or_insert_with(|| PollDriverHandle::spawn(engine_tx))
  }

  fn arm_timer(&mut self, dir_id: DirId) {
    if !self.dir_to_watch.contains_key(&dir_id) {
      return;
    }
    let deadline = Instant::now() + self.interval;
    self.ensure_driver().send(PollCmd::Arm { dir_id, deadline });
  }
}

impl Drop for PollEventSource {
  fn drop(&mut self) {
    if let Some(driver) = self.driver.take() {
      driver.shutdown();
    }
  }
}

impl WatchEventSource for PollEventSource {
  fn acquire(&mut self, dir_id: DirId, dir_path: InternedPath) -> OsWatchId {
    let norm = normalize_dir_path(&dir_path);
    let id = self.entries.insert((dir_id, norm));
    self.dir_to_watch.insert(dir_id, id);
    id
  }

  fn release(&mut self, id: OsWatchId) {
    if let Some((dir_id, _)) = self.entries.remove(id)
      && self.dir_to_watch.get(&dir_id) == Some(&id)
    {
      self.dir_to_watch.remove(&dir_id);
      if let Some(driver) = &self.driver {
        driver.send(PollCmd::Cancel { dir_id });
      }
    }
  }

  #[cfg(feature = "testing")]
  fn is_covered_by_recursive(&self, _id: OsWatchId) -> bool {
    false
  }

  fn flush_plan(&mut self) -> Result<(), Vec<WatchPlanError>> {
    Ok(())
  }

  fn is_polling(&self) -> bool {
    true
  }

  fn on_scan_finished(&mut self, dir_id: DirId) {
    self.arm_timer(dir_id);
  }

  fn close(&mut self) {
    if let Some(driver) = self.driver.take() {
      driver.shutdown();
    }
    self.entries.clear();
    self.dir_to_watch.clear();
  }

  #[cfg(feature = "testing")]
  fn watched_paths(&self) -> Vec<InternedPath> {
    self.entries.values().map(|(_, p)| p.clone()).collect()
  }
}
