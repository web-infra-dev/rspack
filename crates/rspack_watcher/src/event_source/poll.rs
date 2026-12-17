use std::time::Duration;

use rspack_paths::InternedPath;
use rspack_util::fx_hash::FxHashMap;
use slotmap::SlotMap;
use tokio::{sync::mpsc, task::JoinHandle};

use super::WatchEventSource;
use crate::{
  graph::{DirId, EngineMsg, OsWatchId},
  paths::normalize_dir_path,
};

/// Timer-based polling event source enabled when `FsWatcherOptions::poll_interval` is set.
///
/// Arms one timer per active directory after each completed scan so polling never
/// stacks behind slow scans or leaks tasks for removed/released directories.
pub(crate) struct PollEventSource {
  interval: Duration,
  engine_tx: mpsc::UnboundedSender<EngineMsg>,
  entries: SlotMap<OsWatchId, (DirId, InternedPath)>,
  dir_to_watch: FxHashMap<DirId, OsWatchId>,
  timers: FxHashMap<DirId, JoinHandle<()>>,
}

impl PollEventSource {
  pub(crate) fn new(interval: Duration, engine_tx: mpsc::UnboundedSender<EngineMsg>) -> Self {
    Self {
      interval,
      engine_tx,
      entries: SlotMap::with_key(),
      dir_to_watch: FxHashMap::default(),
      timers: FxHashMap::default(),
    }
  }

  fn arm_timer(&mut self, dir_id: DirId) {
    if !self.dir_to_watch.contains_key(&dir_id) {
      return;
    }
    if let Some(prev) = self.timers.remove(&dir_id) {
      prev.abort();
    }
    let interval = self.interval;
    let tx = self.engine_tx.clone();
    let handle = tokio::spawn(async move {
      tokio::time::sleep(interval).await;
      let _ = tx.send(EngineMsg::PollTick { dir_id });
    });
    self.timers.insert(dir_id, handle);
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
      if let Some(handle) = self.timers.remove(&dir_id) {
        handle.abort();
      }
    }
  }

  #[cfg(feature = "testing")]
  fn is_covered_by_recursive(&self, _id: OsWatchId) -> bool {
    false
  }

  fn flush_plan(&mut self) -> rspack_error::Result<()> {
    Ok(())
  }

  fn on_scan_finished(&mut self, dir_id: DirId) {
    self.arm_timer(dir_id);
  }

  fn close(&mut self) {
    for (_, handle) in self.timers.drain() {
      handle.abort();
    }
    self.entries.clear();
    self.dir_to_watch.clear();
  }

  #[cfg(feature = "testing")]
  fn watched_paths(&self) -> Vec<InternedPath> {
    self.entries.values().map(|(_, p)| p.clone()).collect()
  }
}
