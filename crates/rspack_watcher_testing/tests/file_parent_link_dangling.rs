#![cfg(unix)]

use std::{
  fs,
  iter::empty,
  os::unix::fs::symlink,
  time::{Duration, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{EventAggregateHandler, EventHandler, FsWatcher, FsWatcherOptions};
use tokio::{sync::mpsc, time::timeout};

type Batch = (FxHashSet<String>, FxHashSet<String>);
struct Events(mpsc::UnboundedSender<Batch>);

impl EventHandler for Events {}

impl EventAggregateHandler for Events {
  fn on_event_handle(&self, changed: FxHashSet<String>, removed: FxHashSet<String>) {
    self.0.send((changed, removed)).expect("record batch");
  }
}

#[tokio::test]
async fn return_to_a_dangling_parent_link() {
  check_rollback(Dangling::Directory).await;
}

#[tokio::test]
async fn return_to_a_dangling_file_link() {
  check_rollback(Dangling::File).await;
}

#[tokio::test]
async fn unreachable_file_link_does_not_follow_the_normalized_target() {
  check_rollback(Dangling::InvalidFile).await;
}

#[tokio::test]
async fn unreachable_parent_link_does_not_follow_the_normalized_target() {
  check_rollback(Dangling::InvalidDirectory).await;
}

enum Dangling {
  Directory,
  File,
  InvalidFile,
  InvalidDirectory,
}

async fn check_rollback(case: Dangling) {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp.path().canonicalize().expect("root").assert_utf8();
  let current = root.join("current");
  let a = root.join("A");
  let output = a.join("generated.js");
  let leaf = matches!(case, Dangling::File | Dangling::InvalidFile);
  let name = if leaf { "entry.js" } else { "generated.js" };
  let logical = current.join(name);
  let b = root.join("B").join(name);
  fs::create_dir(&a).expect("mkdir A");
  fs::create_dir(root.join("B")).expect("mkdir B");
  fs::write(&output, "initial").expect("write A");
  fs::write(&b, "initial").expect("write B");
  symlink("A", &current).expect("current");
  if leaf {
    symlink("generated.js", a.join(name)).expect("entry");
  }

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
      ([InternedPath::from(&logical)].into_iter(), empty()),
      (empty(), empty()),
      (empty(), empty()),
      UNIX_EPOCH,
      Box::new(Events(tx.clone())),
      Box::new(Events(tx)),
    )
    .await;
  let paths = FxHashSet::from_iter([logical.to_string()]);
  let changed = (paths.clone(), FxHashSet::default());
  let mut expect = async |batch: &Batch, step: &str| {
    let event = timeout(Duration::from_secs(5), rx.recv())
      .await
      .expect(step);
    assert_eq!(event.as_ref(), Some(batch), "{step}");
  };
  expect(&changed, "initial scan").await;
  if matches!(case, Dangling::Directory) {
    fs::rename(&a, root.join("old-A")).expect("move A");
  } else {
    fs::remove_file(&output).expect("remove output");
  }
  expect(&(FxHashSet::default(), paths), "removal").await;
  let switch = |target| {
    let next = root.join("next");
    symlink(target, &next).expect("stage link");
    fs::rename(next, &current).expect("switch");
  };
  switch("B");
  expect(&changed, "switch to B").await;
  fs::write(&b, "active").expect("edit active B");
  expect(&changed, "edit active B").await;
  if matches!(case, Dangling::InvalidFile) {
    fs::remove_file(a.join(name)).expect("unlink entry");
    symlink("missing/../generated.js", a.join(name)).expect("restore entry");
  }
  switch(if matches!(case, Dangling::InvalidDirectory) {
    "missing/../A"
  } else {
    "A"
  });
  expect(&changed, "switch back").await;
  if matches!(case, Dangling::Directory) {
    fs::create_dir(&a).expect("restore A");
  }
  for content in ["regenerated", "edited"] {
    fs::write(&output, content).expect("write A");
    if matches!(case, Dangling::Directory | Dangling::File) {
      expect(&changed, content).await;
    } else {
      assert!(!logical.try_exists().expect("check unreachable path"));
    }
  }
  fs::write(&b, "obsolete").expect("edit obsolete B");
  let stale = timeout(Duration::from_millis(300), rx.recv()).await;
  assert!(stale.is_err(), "unexpected notification: {stale:?}");
  watcher.close().await.expect("close");
}
