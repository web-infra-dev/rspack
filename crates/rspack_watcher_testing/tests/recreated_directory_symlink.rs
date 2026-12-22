#![cfg(target_os = "linux")]

use std::{
  fs,
  iter::{empty, once},
  os::unix::fs::symlink,
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{EventAggregateHandler, EventHandler, FsWatcher, FsWatcherOptions};
use tokio::sync::mpsc;

struct Batches(mpsc::UnboundedSender<(FxHashSet<String>, FxHashSet<String>)>);

impl EventAggregateHandler for Batches {
  fn on_event_handle(&self, changed: FxHashSet<String>, removed: FxHashSet<String>) {
    self.0.send((changed, removed)).expect("send batch");
  }
}

struct Raw;
impl EventHandler for Raw {}

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn follows_recreated_directory_symlink_target() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp.path().canonicalize().expect("root").assert_utf8();
  let target = root.join("external/pkg");
  let nested = target.join("nested");
  let link = root.join("app/link");
  fs::create_dir_all(&nested).expect("create target tree");
  fs::create_dir(root.join("app")).expect("create app");
  symlink(&target, &link).expect("link directory");

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      ..Default::default()
    },
    Default::default(),
  );
  let (tx, mut rx) = mpsc::unbounded_channel();
  watcher
    .watch(
      (empty(), empty()),
      (once(InternedPath::from(&link)), empty()),
      (empty(), empty()),
      // Exclude the freshly created link from initial scan notifications.
      SystemTime::now() + Duration::from_secs(60),
      Box::new(Batches(tx)),
      Box::new(Raw),
    )
    .await;

  let mut expect_batch = async |step: &str, deleted: bool| {
    let (changed, removed) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
      .await
      .expect(step)
      .expect("watcher closed");
    let (expected, other) = if deleted {
      (removed, changed)
    } else {
      (changed, removed)
    };
    assert_eq!(expected, FxHashSet::from_iter([link.to_string()]), "{step}");
    assert!(other.is_empty(), "{step}: {other:?}");
  };

  fs::remove_dir(&nested).expect("remove child");
  expect_batch("remove child", false).await;
  fs::remove_dir(&target).expect("delete target");
  expect_batch("delete target", true).await;
  fs::create_dir(&target).expect("recreate target");
  expect_batch("recreate target", false).await;

  let file = target.join("entry.js");
  fs::write(&file, "first").expect("create file");
  expect_batch("create file", false).await;
  fs::write(&file, "second").expect("edit file");
  expect_batch("edit file", false).await;
  fs::create_dir(&nested).expect("recreate child");
  expect_batch("recreate child", false).await;
  fs::write(nested.join("entry.js"), "nested").expect("write nested file");
  expect_batch("write nested file", false).await;
  watcher.close().await.expect("close");
}
