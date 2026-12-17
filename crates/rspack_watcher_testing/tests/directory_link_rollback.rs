#![cfg(unix)]

use std::{
  fs,
  iter::{empty, once},
  os::unix::fs::symlink,
  time::{Duration, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{EventAggregateHandler, EventHandler, FsWatcher, FsWatcherOptions};
use tokio::{sync::mpsc, time::timeout};

struct Events(mpsc::UnboundedSender<(FxHashSet<String>, FxHashSet<String>)>);

impl EventHandler for Events {}

impl EventAggregateHandler for Events {
  fn on_event_handle(&self, changed: FxHashSet<String>, removed: FxHashSet<String>) {
    self.0.send((changed, removed)).expect("send batch");
  }
}

async fn rollback(recreate: bool) {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp.path().canonicalize().expect("root").assert_utf8();
  let link = root.join("current");
  let file = root.join("A/generated.js");
  for dir in ["A", "B"] {
    fs::create_dir(root.join(dir)).expect("mkdir");
    fs::write(root.join(dir).join("generated.js"), dir).expect("write fixture");
  }
  symlink("A", &link).expect("link A");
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
      UNIX_EPOCH,
      Box::new(Events(tx.clone())),
      Box::new(Events(tx)),
    )
    .await;

  let mut expect = async |step: &str, removed: bool| {
    let batch = timeout(Duration::from_secs(5), rx.recv())
      .await
      .expect(step);
    let paths = FxHashSet::from_iter([link.to_string()]);
    let none = FxHashSet::default();
    let expected = if removed {
      (none, paths)
    } else {
      (paths, none)
    };
    assert_eq!(batch, Some(expected), "{step}");
  };
  expect("initial scan", false).await;
  let destination = if recreate {
    fs::rename(root.join("A"), root.join("old-A")).expect("move A");
    expect("remove A", true).await;
    "A"
  } else {
    symlink("A", root.join("stable")).expect("alias A");
    "stable"
  };
  for dir in ["B", destination] {
    let next = root.join("next");
    symlink(dir, &next).expect("stage link");
    fs::rename(next, &link).expect("replace link");
    expect(dir, false).await;
  }
  if recreate {
    fs::create_dir(root.join("A")).expect("restore A");
    fs::write(&file, "generated").expect("regenerate");
    expect("recreate A", false).await;
  }
  fs::write(&file, "edited").expect("edit A");
  expect("edit A", false).await;
  fs::write(root.join("B/generated.js"), "obsolete").expect("edit B");
  let stale = timeout(Duration::from_millis(300), rx.recv()).await;
  assert!(stale.is_err(), "stale B event: {stale:?}");
  watcher.close().await.expect("close");
}

#[tokio::test]
async fn directory_link_returns_to_an_absent_target() {
  rollback(true).await;
}

#[tokio::test]
async fn directory_link_returns_through_an_alias() {
  rollback(false).await;
}
