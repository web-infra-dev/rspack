#![cfg(unix)]

use std::{
  fs,
  iter::empty,
  os::unix::fs::symlink,
  time::{Duration, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
};
use tokio::{sync::mpsc, time::timeout};

type Batch = (FxHashSet<String>, FxHashSet<String>);
struct Events(mpsc::UnboundedSender<Batch>);

impl EventHandler for Events {}

impl EventAggregateHandler for Events {
  fn on_event_handle(&self, changed: FxHashSet<String>, removed: FxHashSet<String>) {
    self.0.send((changed, removed)).expect("send batch");
  }
}

async fn expect_changes(rx: &mut mpsc::UnboundedReceiver<Batch>, paths: &[&Utf8Path], step: &str) {
  let batch = timeout(Duration::from_secs(5), rx.recv())
    .await
    .expect(step);
  let expected = paths.iter().map(|p| p.to_string()).collect();
  assert_eq!(batch, Some((expected, FxHashSet::default())), "{step}");
}

#[tokio::test]
async fn parent_link_retargets_only_its_file_subscriptions() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp.path().canonicalize().expect("root").assert_utf8();
  let link = root.join("link");
  let staged = root.join("next");
  let a = root.join("A/pkg");
  let b = root.join("B/pkg");
  for dir in [&a, &b] {
    fs::create_dir_all(dir).expect("mkdir");
    for name in ["file.js", "shared.js", "ignored.js"] {
      fs::write(dir.join(name), "initial").expect("write file");
    }
  }
  symlink("A", &link).expect("link A");
  let file = link.join("pkg/file.js");
  let shared = link.join("pkg/shared.js");
  let ignored = link.join("pkg/ignored.js");
  let ignored_target = b.join("ignored.js");
  let direct = a.join("shared.js");
  let files: [&Utf8Path; 4] = [&file, &shared, &ignored, &direct];
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      aggregate_timeout: Some(50),
      ..Default::default()
    },
    FsWatcherIgnored::Path(ignored_target.to_string()),
  );
  let (tx, mut rx) = mpsc::unbounded_channel();
  watcher
    .watch(
      (files.into_iter().map(InternedPath::from), empty()),
      (empty(), empty()),
      (empty(), empty()),
      UNIX_EPOCH,
      Box::new(Events(tx.clone())),
      Box::new(Events(tx)),
    )
    .await;
  expect_changes(&mut rx, &files, "initial scan").await;

  symlink("B", &staged).expect("link B");
  fs::rename(staged, link).expect("replace link");
  expect_changes(&mut rx, &[&file, &shared, &ignored], "retarget").await;
  let (times, _) = watcher.collect_time_info_entries();
  assert!(!times.iter().any(|(p, _)| p == ignored_target.as_str()));

  fs::write(b.join("file.js"), "new").expect("edit B");
  expect_changes(&mut rx, &[&file], "new target").await;
  fs::write(b.join("shared.js"), "new").expect("edit shared B");
  expect_changes(&mut rx, &[&shared], "same parent link").await;
  fs::write(&direct, "old").expect("edit shared A");
  expect_changes(&mut rx, &[&direct], "remaining A subscription").await;

  fs::write(a.join("file.js"), "old").expect("edit detached A");
  fs::write(a.join("ignored.js"), "old").expect("edit formerly accepted A");
  fs::write(ignored_target, "new").expect("edit ignored B");
  let stale = timeout(Duration::from_millis(300), rx.recv()).await;
  assert!(stale.is_err(), "unexpected notification: {stale:?}");
  watcher.close().await.expect("close");
}
