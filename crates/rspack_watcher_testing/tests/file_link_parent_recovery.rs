#![cfg(target_os = "linux")]

use std::{
  fs,
  iter::empty,
  os::unix::fs::symlink,
  sync::Arc,
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath};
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

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn ignore_only_the_target_directory() {
  let temp = tempfile::tempdir().unwrap();
  let root = temp.path().canonicalize().unwrap().assert_utf8();
  let app = root.join("app");
  let ext = root.join("ext");
  let pkg = ext.join("pkg");
  let target = pkg.join("real.js");
  let entry = app.join("entry.js");
  fs::create_dir(&app).unwrap();
  fs::create_dir_all(&pkg).unwrap();
  fs::write(&target, "initial").unwrap();
  symlink(&target, &entry).unwrap();

  let ignored = pkg.to_string();
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      aggregate_timeout: Some(40),
      ..Default::default()
    },
    FsWatcherIgnored::Function(Arc::new(move |path| {
      let skip = path == ignored;
      Box::pin(async move { skip })
    })),
  );
  let (tx, mut rx) = mpsc::unbounded_channel();
  watcher
    .watch(
      ([InternedPath::from(&entry)].into_iter(), empty()),
      (empty(), empty()),
      (empty(), empty()),
      SystemTime::now() + Duration::from_secs(60),
      Box::new(Events(tx.clone())),
      Box::new(Events(tx)),
    )
    .await;
  let wait = Duration::from_secs(5);
  let expected = FxHashSet::from_iter([entry.to_string()]);
  let changed = Some((expected.clone(), FxHashSet::default()));
  fs::write(&target, "before").unwrap();
  assert_eq!(
    timeout(wait, rx.recv()).await.expect("initial edit"),
    changed
  );

  fs::rename(&pkg, root.join("moved")).unwrap();
  let removed = timeout(wait, rx.recv()).await.expect("removal");
  assert_eq!(removed, Some((FxHashSet::default(), expected)));
  fs::create_dir_all(&pkg).unwrap();
  assert!(
    timeout(Duration::from_millis(200), rx.recv())
      .await
      .is_err()
  );
  fs::write(&target, "new").unwrap();
  assert_eq!(timeout(wait, rx.recv()).await.expect("recreation"), changed);
  fs::write(&target, "after").unwrap();
  assert_eq!(timeout(wait, rx.recv()).await.expect("later edit"), changed);
  watcher.close().await.unwrap();
}
