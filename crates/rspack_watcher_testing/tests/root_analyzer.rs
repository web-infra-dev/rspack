#![cfg(any(target_os = "macos", target_os = "windows"))]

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
use tokio::sync::mpsc;

#[path = "../../rspack_watcher/tests/helpers/snapshot.rs"]
mod snapshot;

struct Changes(mpsc::UnboundedSender<FxHashSet<String>>);

impl EventHandler for Changes {}

impl EventAggregateHandler for Changes {
  fn on_event_handle(&self, changed: FxHashSet<String>, _: FxHashSet<String>) {
    self.0.send(changed).expect("record changes");
  }
}

#[tokio::test]
async fn nested_file_subscription_keeps_the_entire_context_watched() {
  let tmp = tempfile::tempdir().expect("create fixture");
  let root = tmp.path().canonicalize().expect("root").assert_utf8();
  let sub = root.join("pkg");
  let nested = sub.join("entry.js");
  let sibling = root.join("sibling.js");
  fs::create_dir(&sub).expect("create package");
  fs::write(&nested, "nested").expect("write entry");
  fs::write(&sibling, "before").expect("write sibling");
  fs::File::open(&sibling)
    .expect("open sibling")
    .set_modified(SystemTime::now() - Duration::from_secs(60))
    .expect("age sibling");

  let watcher = FsWatcher::new(FsWatcherOptions::default(), Default::default());
  let (tx, mut rx) = mpsc::unbounded_channel();
  watcher
    .watch(
      (once(InternedPath::from(nested)), empty()),
      (once(InternedPath::from(&root)), empty()),
      (empty(), empty()),
      SystemTime::now(),
      Box::new(Changes(tx.clone())),
      Box::new(Changes(tx)),
    )
    .await;

  let (initial, _) =
    snapshot::wait_for_snapshot(&watcher, |files, _| snapshot::has_file(files, &sibling)).await;
  let Some(TimeInfoEntry::Entry {
    timestamp: before, ..
  }) = snapshot::entry(&initial, &sibling)
  else {
    panic!("missing sibling in initial snapshot");
  };
  fs::write(&sibling, "after").expect("edit sibling");
  tokio::time::timeout(Duration::from_secs(5), async {
    while let Some(changed) = rx.recv().await {
      let (files, _) = watcher.collect_time_info_entries();
      if changed.contains(root.as_str())
        && matches!(
          snapshot::entry(&files, &sibling),
          Some(TimeInfoEntry::Entry { timestamp, .. }) if timestamp != before
        )
      {
        return;
      }
    }
    panic!("watcher closed");
  })
  .await
  .expect("context should receive edits outside pkg");
  watcher.close().await.expect("close");
}
