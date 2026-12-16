#![cfg(unix)]

use std::{
  fs,
  iter::empty,
  os::unix::fs::symlink,
  time::{Duration, SystemTime, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path};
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
async fn switching_back_to_missing_children_follows_regeneration() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp.path().canonicalize().expect("root").assert_utf8();
  let link = root.join("current");
  let names = ["generated.js", "generated.css"];
  for dir in ["A", "B"] {
    fs::create_dir(root.join(dir)).expect("mkdir");
    for name in names {
      fs::write(root.join(dir).join(name), dir).expect("write file");
    }
  }
  symlink("A", &link).expect("link A");
  let files = names.map(|name| link.join(name));
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      ..Default::default()
    },
    Default::default(),
  );
  let (tx, mut rx) = mpsc::unbounded_channel();
  let watch = |added: &[&Utf8Path], start| {
    watcher.watch(
      (added.iter().copied().map(InternedPath::from), empty()),
      (empty(), empty()),
      (empty(), empty()),
      start,
      Box::new(Events(tx.clone())),
      Box::new(Events(tx.clone())),
    )
  };
  let mut expect = async |changed: &[&Utf8Path], removed: &[&Utf8Path], step: &str| {
    let paths = |files: &[&Utf8Path]| files.iter().map(|p| p.to_string()).collect();
    let batch = timeout(Duration::from_secs(5), rx.recv())
      .await
      .expect(step);
    assert_eq!(batch, Some((paths(changed), paths(removed))), "{step}");
  };
  let both = files.each_ref().map(|file| file.as_path());
  watch(&both, UNIX_EPOCH).await;
  expect(&both, &[], "initial scan").await;
  for (name, file) in names.into_iter().zip(both) {
    fs::remove_file(root.join("A").join(name)).expect("delete A file");
    expect(&[], &[file], "removal").await;
  }
  for dir in ["B", "A"] {
    let next = root.join("next");
    symlink(dir, &next).expect("stage link");
    fs::rename(next, &link).expect("replace link");
    expect(&both, &[], dir).await;
  }

  for (name, file) in names.into_iter().zip(both) {
    let target = root.join("A").join(name);
    fs::write(&target, "generated").expect("regenerate");
    expect(&[file], &[], "regenerated A file").await;
    watch(&[], SystemTime::now()).await;
    fs::write(&target, "edited").expect("edit A");
    expect(&[file], &[], "edited A file").await;
    fs::write(root.join("B").join(name), "obsolete").expect("edit B");
  }
  let stale = timeout(Duration::from_millis(300), rx.recv()).await;
  assert!(stale.is_err(), "unexpected B notification: {stale:?}");
  watcher.close().await.expect("close");
}
