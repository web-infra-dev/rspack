use std::{
  sync::{Arc, Weak},
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{EventAggregateHandler, EventHandler, FsEventKind, FsWatcher};
use tokio::sync::mpsc;

struct FailingHandler;

impl EventHandler for FailingHandler {
  fn on_delete(&self, _path: String) -> rspack_error::Result<()> {
    Err(rspack_error::error!("delete failed"))
  }

  fn on_context_remove(&self, _path: String) -> rspack_error::Result<()> {
    Err(rspack_error::error!("context removal failed"))
  }
}

struct Recorder(mpsc::UnboundedSender<String>);

impl EventAggregateHandler for Recorder {
  fn on_error(&self, error: rspack_error::Error) {
    self.0.send(error.to_string()).expect("record error");
  }

  fn on_event_handle(&self, _changed: FxHashSet<String>, _deleted: FxHashSet<String>) {
    self.0.send("aggregate".into()).expect("record aggregate");
  }
}

async fn watch_missing(
  watcher: &FsWatcher,
  temp: &tempfile::TempDir,
  handler: impl EventHandler + Send + 'static,
) -> (InternedPath, mpsc::UnboundedReceiver<String>) {
  let root = temp
    .path()
    .canonicalize()
    .expect("resolve fixture")
    .assert_utf8();
  let missing = InternedPath::from(root.join("missing.js"));
  let (tx, rx) = mpsc::unbounded_channel();
  watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (std::iter::once(root.into()), std::iter::empty()),
      (std::iter::once(missing.clone()), std::iter::empty()),
      SystemTime::now(),
      Box::new(Recorder(tx)),
      Box::new(handler),
    )
    .await;
  (missing, rx)
}

#[tokio::test]
async fn reports_each_handler_error_and_finishes_the_batch() {
  let temp = tempfile::tempdir().expect("create fixture");
  let watcher = FsWatcher::new(Default::default(), Default::default());
  let (missing, mut rx) = watch_missing(&watcher, &temp, FailingHandler).await;

  // Watching the file and its parent produces both callbacks in one batch.
  watcher.trigger_event(&missing, FsEventKind::Remove);
  for expected in ["delete failed", "context removal failed", "aggregate"] {
    let actual = tokio::time::timeout(Duration::from_secs(5), rx.recv())
      .await
      .expect("timed out waiting for callback")
      .expect("delivery channel closed");
    assert!(
      actual.contains(expected),
      "expected {expected}, got {actual}"
    );
  }
  watcher.close().await.expect("close watcher");
}

struct PauseOnDelete(Weak<FsWatcher>, Arc<tokio::sync::Notify>);

impl EventHandler for PauseOnDelete {
  fn on_delete(&self, _path: String) -> rspack_error::Result<()> {
    self.0.upgrade().expect("live watcher").pause()?;
    self.1.notify_one();
    Ok(())
  }
}

#[tokio::test]
async fn pausing_during_delivery_cancels_the_pending_aggregate() {
  let temp = tempfile::tempdir().expect("create fixture");
  let watcher = Arc::new(FsWatcher::new(
    rspack_watcher::FsWatcherOptions {
      aggregate_timeout: Some(0),
      ..Default::default()
    },
    Default::default(),
  ));
  let paused = Arc::new(tokio::sync::Notify::new());
  let handler = PauseOnDelete(Arc::downgrade(&watcher), Arc::clone(&paused));
  let (missing, mut rx) = watch_missing(&watcher, &temp, handler).await;

  watcher.trigger_event(&missing, FsEventKind::Remove);
  tokio::time::timeout(Duration::from_secs(5), paused.notified())
    .await
    .expect("delete handler should pause aggregation");
  assert!(
    tokio::time::timeout(Duration::from_millis(100), rx.recv())
      .await
      .is_err()
  );
  assert!(watcher.take_aggregated().1.contains(missing.as_str()));
  watcher.close().await.expect("close watcher");
}
