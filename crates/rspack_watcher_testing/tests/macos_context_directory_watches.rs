#![cfg(target_os = "macos")]

use std::{
  fs,
  iter::{empty, once},
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherOptions, TimeInfoEntry,
};
use tokio::{
  sync::mpsc,
  time::{Instant, timeout, timeout_at},
};

struct Changes(mpsc::UnboundedSender<FxHashSet<String>>);

impl EventAggregateHandler for Changes {
  fn on_event_handle(&self, changed: FxHashSet<String>, _: FxHashSet<String>) {
    self.0.send(changed).expect("send aggregated changes");
  }
}

impl EventHandler for Changes {}

#[tokio::test]
async fn context_reports_edits_in_an_existing_subdirectory() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let context = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let sub = context.join("sub");
  let file = sub.join("a.js");
  fs::create_dir(&sub).expect("create subdirectory");
  fs::write(&file, "before").expect("create file");
  let past = SystemTime::now() - Duration::from_secs(10);
  for path in [&file, &sub, &context] {
    fs::File::open(path)
      .expect("open fixture")
      .set_modified(past)
      .expect("age fixture");
  }

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(50),
      ..Default::default()
    },
    Default::default(),
  );
  let (tx, mut rx) = mpsc::unbounded_channel();
  watcher
    .watch(
      (empty(), empty()),
      (once(InternedPath::from(context.clone())), empty()),
      (empty(), empty()),
      SystemTime::now(),
      Box::new(Changes(tx.clone())),
      Box::new(Changes(tx)),
    )
    .await;
  assert!(
    watcher
      .collect_time_info_entries()
      .0
      .iter()
      .any(|(path, entry)| path == file.as_str() && matches!(entry, TimeInfoEntry::Entry { .. })),
    "initial scan missed sub/a.js"
  );
  // Discard any initial batches before the only edit under test.
  let deadline = Instant::now() + Duration::from_millis(300);
  while let Ok(batch) = timeout_at(deadline, rx.recv()).await {
    batch.expect("watcher stopped during initialization");
  }

  fs::write(&file, "after").expect("edit sub/a.js");
  let changed = timeout(Duration::from_secs(5), rx.recv())
    .await
    .expect("timed out waiting for context change after editing sub/a.js")
    .expect("watcher stopped");
  assert!(changed.contains(context.as_str()), "{changed:?}");
  watcher.close().await.expect("close watcher");
}
