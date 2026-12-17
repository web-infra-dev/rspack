#![cfg(unix)]

use std::{
  fs,
  iter::empty,
  os::unix::fs::symlink,
  time::{Duration, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8PathBuf};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{EventAggregateHandler, EventHandler, FsWatcher, FsWatcherOptions};
use tokio::{sync::mpsc, time::timeout};

type Batch = (FxHashSet<String>, FxHashSet<String>);
struct Events(mpsc::UnboundedSender<Batch>);

impl EventHandler for Events {}

impl EventAggregateHandler for Events {
  fn on_event_handle(&self, changed: FxHashSet<String>, removed: FxHashSet<String>) {
    self.0.send((changed, removed)).expect("send batch");
  }
}

enum Switch {
  ThroughAlias,
  SharedAlias,
  Unreachable,
}

async fn check_switch(switch: Switch) {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp.path().canonicalize().expect("root").assert_utf8();
  let current = root.join("current");
  let stable = root.join("stable");
  let b = root.join("B/generated.js");
  for dir in ["A", "B"] {
    fs::create_dir(root.join(dir)).expect("mkdir");
    fs::write(root.join(dir).join("generated.js"), dir).expect("create fixture");
  }
  symlink("A", &current).expect("current");
  let mut dirs = vec![current.clone()];
  if matches!(switch, Switch::SharedAlias) {
    symlink("B", &stable).expect("stable");
    let other = root.join("other");
    symlink("stable", &other).expect("other");
    dirs.push(other);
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
      (empty(), empty()),
      (dirs.iter().map(InternedPath::from), empty()),
      (empty(), empty()),
      UNIX_EPOCH,
      Box::new(Events(tx.clone())),
      Box::new(Events(tx)),
    )
    .await;

  let mut expect = async |step: &str, paths: &[Utf8PathBuf]| {
    if paths.is_empty() {
      let event = timeout(Duration::from_millis(300), rx.recv()).await;
      assert!(event.is_err(), "{step}: {event:?}");
      return;
    }
    let batch = timeout(Duration::from_secs(5), rx.recv())
      .await
      .expect(step);
    let changed = paths.iter().map(ToString::to_string).collect();
    assert_eq!(batch, Some((changed, FxHashSet::default())), "{step}");
  };
  expect("initial", &dirs).await;
  let replace = |link, target: &str| {
    let next = root.join("next");
    symlink(target, &next).expect("stage link");
    fs::rename(next, link).expect("replace link");
  };
  if matches!(switch, Switch::Unreachable) {
    replace(&current, "missing/../B");
    expect("retarget to unreachable B", &dirs).await;
    assert!(!current.exists());
    let (files, _) = watcher.collect_time_info_entries();
    assert!(
      !files.iter().any(|(path, _)| path == b.as_str()),
      "{files:?}"
    );
  } else {
    if matches!(switch, Switch::ThroughAlias) {
      symlink("B", &stable).expect("stable");
    }
    replace(&current, "stable");
    expect("retarget current", &dirs[..1]).await;
    replace(&stable, "A");
    expect("retarget stable", &dirs).await;
    fs::write(root.join("A/generated.js"), "edited").expect("edit A");
    expect("edit A", &dirs).await;
  }
  fs::write(&b, "obsolete").expect("edit B");
  expect("unexpected B event", &[]).await;
  if matches!(switch, Switch::Unreachable) {
    fs::create_dir(root.join("missing")).expect("restore parent");
    replace(&current, "missing/../B");
    expect("retarget to reachable B", &dirs).await;
    fs::write(b, "reachable").expect("edit reachable B");
    expect("edit B", &dirs).await;
  }
  watcher.close().await.expect("close");
}

#[tokio::test]
async fn follows_retargeted_intermediate_link() {
  check_switch(Switch::ThroughAlias).await;
}

#[tokio::test]
async fn refreshes_all_directories_sharing_a_link() {
  check_switch(Switch::SharedAlias).await;
}

#[tokio::test]
async fn skips_a_directory_behind_an_unreachable_parent() {
  check_switch(Switch::Unreachable).await;
}
