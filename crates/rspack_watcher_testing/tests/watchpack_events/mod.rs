use std::{
  sync::{Arc, Mutex, MutexGuard},
  time::Duration,
};

use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{EventAggregateHandler, EventHandler, FsEventKind};
use tokio::time::sleep;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordedRawKind {
  Change,
  Remove,
  ContextRemove,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordedEvents {
  pub raw_order: Vec<(String, RecordedRawKind)>,
  aggregates: Vec<(String, FsEventKind)>,
}

impl RecordedEvents {
  pub fn last_aggregate(&self, path: &str) -> Option<FsEventKind> {
    self.aggregates_for(path).next_back()
  }

  pub fn aggregates_for(&self, path: &str) -> impl DoubleEndedIterator<Item = FsEventKind> {
    self
      .aggregates
      .iter()
      .filter(move |(p, _)| p == path)
      .map(|(_, kind)| *kind)
  }

  pub fn raw_for(&self, path: &str) -> Vec<RecordedRawKind> {
    self
      .raw_order
      .iter()
      .filter(|(p, _)| p == path)
      .map(|(_, kind)| *kind)
      .collect()
  }
}

#[derive(Clone, Default)]
pub struct RecordingHandler(Arc<Mutex<RecordedEvents>>);

impl RecordingHandler {
  pub fn events(&self) -> MutexGuard<'_, RecordedEvents> {
    self.0.lock().expect("recorder lock poisoned")
  }

  pub fn clear(&self) {
    *self.events() = RecordedEvents::default();
  }

  pub fn snapshot(&self) -> RecordedEvents {
    self.events().clone()
  }

  fn record(&self, path: String, kind: RecordedRawKind) {
    eprintln!("OBS RAW {path} {kind:?}");
    self.events().raw_order.push((path, kind));
  }
}

impl EventAggregateHandler for RecordingHandler {
  fn on_event_handle(&self, changed: FxHashSet<String>, deleted: FxHashSet<String>) {
    eprintln!("OBS AGG {changed:?} {deleted:?}");
    assert!(changed.is_disjoint(&deleted));
    let mut rec = self.events();
    rec
      .aggregates
      .extend(changed.into_iter().map(|path| (path, FsEventKind::Change)));
    rec
      .aggregates
      .extend(deleted.into_iter().map(|path| (path, FsEventKind::Remove)));
  }

  fn on_error(&self, error: rspack_error::Error) {
    panic!("unexpected watcher error: {error}");
  }
}

impl EventHandler for RecordingHandler {
  fn on_change(&self, path: String) -> rspack_error::Result<()> {
    self.record(path, RecordedRawKind::Change);
    Ok(())
  }

  fn on_delete(&self, path: String) -> rspack_error::Result<()> {
    self.record(path, RecordedRawKind::Remove);
    Ok(())
  }

  fn on_context_remove(&self, path: String) -> rspack_error::Result<()> {
    self.record(path, RecordedRawKind::ContextRemove);
    Ok(())
  }
}

pub async fn wait_until(predicate: impl Fn() -> bool, label: &str) {
  let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  loop {
    if predicate() {
      return;
    }
    assert!(
      tokio::time::Instant::now() < deadline,
      "timed out waiting for {label}"
    );
    sleep(Duration::from_millis(25)).await;
  }
}
