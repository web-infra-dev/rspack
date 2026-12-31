use std::sync::{
  Arc,
  atomic::{AtomicBool, Ordering},
};

use rspack_paths::InternedPath;
use rspack_util::fx_hash::FxHashSet;
use tokio::sync::Notify;

use crate::{
  EventAggregateHandler, EventHandler, FsEvent, FsEventKind, RawEvent, ResolvedEvents,
  aggregator::Aggregator,
};

struct Delivery(Arc<Notify>);

impl EventHandler for Delivery {
  fn on_change(&self, _: String) -> rspack_error::Result<()> {
    self.0.notify_one();
    Ok(())
  }

  fn on_delete(&self, _: String) -> rspack_error::Result<()> {
    self.0.notify_one();
    Ok(())
  }
}

struct NoAggregate;

impl EventAggregateHandler for NoAggregate {
  fn on_event_handle(&self, _: FxHashSet<String>, _: FxHashSet<String>) {
    panic!("paused executor delivered an aggregate");
  }
}

/// Send each event in a separate dispatch and snapshot the pending sets after its raw callback.
pub async fn pending_executor_snapshots(
  events: impl IntoIterator<Item = (InternedPath, FsEventKind)>,
) -> Vec<(FxHashSet<String>, FxHashSet<String>)> {
  let paused = Arc::new(AtomicBool::new(false));
  let mut aggregator = Aggregator::new(None, Arc::clone(&paused));
  let delivered = Arc::new(Notify::new());
  aggregator.attach_handlers(
    Box::new(NoAggregate),
    Box::new(Delivery(Arc::clone(&delivered))),
  );
  paused.store(true, Ordering::Relaxed);

  let pending = aggregator.aggregated();
  let mut snapshots = Vec::new();
  for (path, kind) in events {
    aggregator.push(ResolvedEvents {
      dependencies: vec![FsEvent {
        path: path.clone(),
        kind,
      }],
      raw: vec![RawEvent {
        path,
        kind: kind.into(),
      }],
      recovered: Vec::new(),
    });
    delivered.notified().await;
    let files = pending.lock().expect("aggregated sets poisoned");
    snapshots.push((files.changed.clone(), files.deleted.clone()));
  }
  aggregator.close();
  snapshots
}
