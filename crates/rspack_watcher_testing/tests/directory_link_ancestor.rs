#![cfg(unix)]

use std::{
  fs,
  iter::empty,
  os::unix::fs::symlink,
  time::{Duration, SystemTime, UNIX_EPOCH},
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
    self.0.send((changed, removed)).expect("send batch");
  }
}

enum Restore {
  AncestorLink,
  MissingDirectory,
}

async fn recover(original: &str, destination: &str, restore: Restore) {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp.path().canonicalize().expect("root").assert_utf8();
  let current = root.join("current");
  let a = root.join(original);
  let b = root.join("B/pkg");
  for dir in [&a, &b] {
    fs::create_dir_all(dir).expect("create target");
    fs::write(dir.join("generated.js"), "before").expect("create file");
  }
  fs::create_dir_all(root.join("build")).expect("create build");
  symlink(original, &current).expect("current");
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      ..Default::default()
    },
    Default::default(),
  );
  let (tx, mut rx) = mpsc::unbounded_channel();
  let watch = |added: Option<InternedPath>, start| {
    watcher.watch(
      (empty(), empty()),
      (added.into_iter(), empty()),
      (empty(), empty()),
      start,
      Box::new(Events(tx.clone())),
      Box::new(Events(tx.clone())),
    )
  };
  let replace = |name: &str, target: &str| {
    let next = root.join("next");
    symlink(target, &next).expect("stage link");
    fs::rename(next, root.join(name)).expect("replace link");
  };
  let quiet = Duration::from_millis(300);
  let drain = async |rx: &mut mpsc::UnboundedReceiver<Batch>| {
    while let Ok(Some(_)) = timeout(quiet, rx.recv()).await {}
  };
  let expected = || {
    Some((
      FxHashSet::from_iter([current.to_string()]),
      FxHashSet::default(),
    ))
  };
  let wait = Duration::from_secs(5);
  watch(Some(InternedPath::from(&current)), UNIX_EPOCH).await;
  assert_eq!(timeout(wait, rx.recv()).await.expect("initial"), expected());

  replace("current", destination);
  let switch = timeout(wait, rx.recv()).await.expect("retarget");
  assert!(!current.exists());
  match restore {
    Restore::AncestorLink => {
      symlink("B", root.join("stage")).expect("create ancestor link");
      drain(&mut rx).await;
      replace("stage", "A");
    }
    Restore::MissingDirectory => {
      fs::create_dir(root.join("build/tmp")).expect("create missing parent")
    }
  }
  drain(&mut rx).await;
  watch(None, SystemTime::now()).await;
  drain(&mut rx).await;
  assert_eq!(current.canonicalize_utf8().expect("resolve"), a);
  for edit in ["first", "second"] {
    fs::write(a.join("generated.js"), edit).expect("edit A");
    assert_eq!(timeout(wait, rx.recv()).await.expect(edit), expected());
  }
  assert_eq!(switch, expected(), "retarget must report a change");
  fs::write(b.join("generated.js"), "obsolete").expect("edit B");
  assert!(timeout(quiet, rx.recv()).await.is_err());
  watcher.close().await.expect("close");
}

#[tokio::test]
async fn follows_a_new_symlink_above_a_missing_target() {
  recover("A/pkg", "stage/pkg", Restore::AncestorLink).await;
}

#[tokio::test]
async fn watches_the_first_missing_component_before_multiple_parent_traversals() {
  recover("A", "build/tmp/../../A", Restore::MissingDirectory).await;
}

#[tokio::test]
async fn a_missing_hop_in_a_newly_scanned_parent_keeps_the_link_change() {
  recover("build/A", "build/tmp/../A", Restore::MissingDirectory).await;
}
