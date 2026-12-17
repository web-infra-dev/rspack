#![cfg(unix)]

use std::{
  fs,
  os::unix::fs::symlink,
  time::{Duration, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{EventAggregateHandler, EventHandler, FsWatcher, FsWatcherOptions};
use tokio::{sync::mpsc, time::timeout};

type Batch = (FxHashSet<String>, FxHashSet<String>);
struct Recorder(mpsc::UnboundedSender<Batch>);

impl EventAggregateHandler for Recorder {
  fn on_event_handle(&self, changed: FxHashSet<String>, deleted: FxHashSet<String>) {
    let _ = self.0.send((changed, deleted));
  }
}

impl EventHandler for Recorder {}

async fn expect_batch(rx: &mut mpsc::UnboundedReceiver<Batch>, paths: &[&Path], step: &str) {
  let batch = timeout(Duration::from_secs(5), rx.recv()).await;
  let changed = paths.iter().map(|p| p.to_string()).collect();
  let expected = (changed, FxHashSet::default());
  assert_eq!(batch.expect(step), Some(expected), "{step}");
}

async fn retarget(shared: bool) {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp.path().canonicalize().expect("root").assert_utf8();
  let entry = root.join("src/entry.js");
  let alias = root.join("src/alias.js");
  let staged = root.join("src/.next");
  let v1 = root.join("pkg-v1/index.js");
  let v2 = root.join("pkg-v2/index.js");
  for dir in ["src", "pkg-v1", "pkg-v2"] {
    fs::create_dir(root.join(dir)).expect("mkdir");
  }
  fs::write(&v1, "one").expect("v1");
  fs::write(&v2, "two").expect("v2");
  symlink(&v1, &entry).expect("entry");
  let mut files = vec![entry.as_path()];
  if shared {
    #[cfg(target_os = "macos")]
    fs::File::open(&v1)
      .expect("open v1")
      // Use a 1 ms mtime to narrow FS_ACCURACY to 10 ms during the initial scan.
      .set_modified(UNIX_EPOCH + Duration::from_millis(1))
      .expect("set v1 mtime");
    symlink(&v1, &alias).expect("alias");
    files.extend([alias.as_path(), v1.as_path()]);
  }

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      ..Default::default()
    },
    Default::default(),
  );
  let (tx, mut rx) = mpsc::unbounded_channel();
  let watch = |added: &[&Path], removed: &[&Path]| {
    watcher.watch(
      (
        added.iter().copied().map(InternedPath::from),
        removed.iter().copied().map(InternedPath::from),
      ),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      if added.is_empty() {
        std::time::SystemTime::now()
      } else {
        UNIX_EPOCH
      },
      Box::new(Recorder(tx.clone())),
      Box::new(Recorder(tx.clone())),
    )
  };
  watch(&files, &[]).await;
  expect_batch(&mut rx, &files, "initial scan").await;
  symlink(&v2, &staged).expect("stage v2");
  fs::rename(&staged, &entry).expect("replace link");
  expect_batch(&mut rx, &[&entry], "retarget").await;

  watch(&[], &[]).await;
  if shared {
    fs::write(&v1, "old").expect("edit v1");
    expect_batch(&mut rx, &[&alias, &v1], "remaining v1 subscriptions").await;
  }
  fs::write(&v2, "new").expect("edit v2");
  expect_batch(&mut rx, &[&entry], "edit v2").await;
  if !shared {
    fs::write(&v1, "old").expect("edit v1");
    let stale = timeout(Duration::from_millis(300), rx.recv()).await;
    assert!(stale.is_err(), "unexpected v1 notification: {stale:?}");
  }
  watch(&[], &files).await;
  assert_eq!(watcher.index_sizes(), (0, 0));
  watcher.close().await.expect("close");
}

#[tokio::test]
async fn file_link_moves_to_new_target() {
  retarget(false).await;
}

#[tokio::test]
async fn file_link_leaves_shared_target_subscribed() {
  retarget(true).await;
}
