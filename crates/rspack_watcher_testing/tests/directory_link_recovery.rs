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

enum Recovery {
  MissingParent,
  RealDirectory,
  MissingTarget,
}

async fn recover(case: Recovery) {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp.path().canonicalize().expect("root").assert_utf8();
  let current = root.join("current");
  let a = root.join("A");
  for dir in ["A", "B"] {
    fs::create_dir(root.join(dir)).expect("mkdir");
    fs::write(root.join(dir).join("generated.js"), dir).expect("fixture");
  }
  symlink("A", &current).expect("initial link");
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      ..Default::default()
    },
    Default::default(),
  );
  let (tx, mut rx) = mpsc::unbounded_channel();
  let watch = |initial: bool| {
    let dirs = initial.then(|| InternedPath::from(&current)).into_iter();
    watcher.watch(
      (empty(), empty()),
      (dirs, empty()),
      (empty(), empty()),
      if initial {
        UNIX_EPOCH
      } else {
        SystemTime::now()
      },
      Box::new(Events(tx.clone())),
      Box::new(Events(tx.clone())),
    )
  };
  let replace = |name: &str, target: &str| {
    let next = root.join("next");
    symlink(target, &next).expect("stage link");
    fs::rename(next, root.join(name)).expect("replace link");
  };
  let changed = async |rx: &mut mpsc::UnboundedReceiver<Batch>, step: &str| {
    let batch = timeout(Duration::from_secs(5), rx.recv())
      .await
      .expect(step);
    let paths = FxHashSet::from_iter([current.to_string()]);
    assert_eq!(batch, Some((paths, FxHashSet::default())), "{step}");
  };
  let drain = async |rx: &mut mpsc::UnboundedReceiver<Batch>| {
    while let Ok(Some(_)) = timeout(Duration::from_millis(300), rx.recv()).await {}
  };
  watch(true).await;
  changed(&mut rx, "initial").await;
  match case {
    Recovery::MissingParent => {
      replace("current", "build/../A");
      changed(&mut rx, "unreachable A").await;
      assert!(!current.exists());
      fs::create_dir(root.join("build")).expect("restore parent");
    }
    Recovery::RealDirectory => {
      replace("current", "B");
      changed(&mut rx, "switch to B").await;
      let saved = root.join("saved");
      fs::rename(&a, &saved).expect("save A");
      symlink("B", &a).expect("temporary alias");
      drain(&mut rx).await;
      replace("current", "A");
      changed(&mut rx, "switch through alias").await;
      fs::remove_file(&a).expect("unlink alias");
      drain(&mut rx).await;
      fs::rename(saved, &a).expect("restore A");
    }
    Recovery::MissingTarget => {
      replace("current", "stage");
      changed(&mut rx, "missing stage").await;
      symlink("B", root.join("stage")).expect("restore as link");
      drain(&mut rx).await;
      replace("stage", "A");
    }
  }
  drain(&mut rx).await;
  watch(false).await;
  drain(&mut rx).await;
  assert_eq!(current.canonicalize_utf8().expect("resolve current"), a);
  for content in ["first edit", "second edit"] {
    fs::write(a.join("generated.js"), content).expect("edit A");
    changed(&mut rx, content).await;
  }
  fs::write(root.join("B/generated.js"), "obsolete").expect("edit B");
  let stale = timeout(Duration::from_millis(300), rx.recv()).await;
  assert!(stale.is_err(), "stale B notification: {stale:?}");
  watcher.close().await.expect("close");
}

#[tokio::test]
async fn follows_a_target_when_its_parent_traversal_becomes_valid() {
  recover(Recovery::MissingParent).await;
}

#[tokio::test]
async fn follows_a_real_directory_replacing_an_intermediate_link() {
  recover(Recovery::RealDirectory).await;
}

#[tokio::test]
async fn follows_a_link_created_at_a_missing_directory_target() {
  recover(Recovery::MissingTarget).await;
}
