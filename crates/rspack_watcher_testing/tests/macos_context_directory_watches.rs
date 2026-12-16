#![cfg(target_os = "macos")]

#[path = "../../rspack_watcher/tests/helpers/snapshot.rs"]
mod snapshot;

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
use snapshot::{entry, has_file, wait_for_snapshot};
use tokio::{sync::mpsc, time::timeout};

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
  let (initial, _) = wait_for_snapshot(&watcher, |files, _| has_file(files, &file)).await;
  let Some(TimeInfoEntry::Entry {
    timestamp: before, ..
  }) = entry(&initial, &file)
  else {
    panic!("initial scan missed sub/a.js");
  };
  let edited_at = rspack_util::time::current_time();
  fs::write(&file, "after").expect("edit sub/a.js");
  let mut last = None;
  let result = timeout(Duration::from_secs(5), async {
    loop {
      let changed = rx.recv().await.expect("watcher stopped");
      if changed.contains(context.as_str())
        && matches!(entry(&watcher.collect_time_info_entries().0, &file), Some(TimeInfoEntry::Entry { safe_time, accuracy: 0, timestamp })
              if *safe_time >= edited_at && timestamp != before)
      {
        return;
      }
      last = Some(changed);
    }
  })
  .await;
  assert!(
    result.is_ok(),
    "edit to {file} missing: {last:?}, {:?}",
    watcher.collect_time_info_entries()
  );
  watcher.close().await.expect("close watcher");
}
