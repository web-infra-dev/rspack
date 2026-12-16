#![cfg(unix)]

#[path = "../../rspack_watcher/tests/helpers/snapshot.rs"]
mod snapshot;

use std::{
  fs,
  iter::empty,
  os::unix::fs::symlink,
  time::{Duration, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{EventAggregateHandler, EventHandler, FsWatcher, FsWatcherOptions};
use snapshot::{entry, has_file, wait_for_snapshot};
use tokio::{sync::mpsc, time::timeout};

struct Batches(mpsc::UnboundedSender<(FxHashSet<String>, FxHashSet<String>)>);
struct Changes(std::sync::mpsc::Sender<String>);

impl EventAggregateHandler for Batches {
  fn on_event_handle(&self, changed: FxHashSet<String>, deleted: FxHashSet<String>) {
    self.0.send((changed, deleted)).expect("send batch");
  }
}

impl EventHandler for Changes {
  fn on_change(&self, path: String) -> rspack_error::Result<()> {
    self.0.send(path).expect("send change");
    Ok(())
  }
}

async fn retarget(shared: bool) {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp.path().canonicalize().expect("root").assert_utf8();
  let link = root.join("src/dir");
  let staged = root.join("src/.next");
  let a = root.join("a");
  let b = root.join("b");
  let old = a.join("sub/deep/old.js");
  let existing = b.join("sub/deep/existing.js");
  let created = b.join("sub/deep/new.js");
  fs::create_dir(root.join("src")).expect("mkdir src");
  for file in [&old, &existing] {
    fs::create_dir_all(file.parent().expect("parent")).expect("mkdir deep");
    fs::write(file, "before").expect("write fixture");
  }
  symlink(&a, &link).expect("link a");

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      ..Default::default()
    },
    Default::default(),
  );
  let (tx, mut rx) = mpsc::unbounded_channel();
  let (raw_tx, raw) = std::sync::mpsc::channel();
  let mut dirs = vec![link.as_path()];
  if shared {
    dirs.extend([a.as_path(), b.as_path()]);
  }
  watcher
    .watch(
      (empty(), empty()),
      (dirs.iter().copied().map(InternedPath::from), empty()),
      (empty(), empty()),
      UNIX_EPOCH,
      Box::new(Batches(tx)),
      Box::new(Changes(raw_tx)),
    )
    .await;

  let mut expect_change = async |file: &Path, logical: &[&Path]| {
    let batch = timeout(Duration::from_secs(5), rx.recv())
      .await
      .expect("change timeout")
      .expect("watcher closed");
    let expected = logical.iter().map(|p| p.to_string()).collect();
    assert_eq!(batch, (expected, FxHashSet::default()), "{file}");
    let paths: Vec<_> = raw.try_iter().collect();
    assert!(
      paths.iter().any(|p| p == file.as_str()),
      "{file}: {paths:?}"
    );
  };
  expect_change(&old, &dirs).await;
  symlink(&b, &staged).expect("stage b");
  fs::rename(staged, &link).expect("replace link");
  expect_change(&link, &[&link]).await;
  let (files, _) = wait_for_snapshot(&watcher, |files, _| has_file(files, &existing)).await;
  assert_eq!(has_file(&files, &old), shared);

  dirs.retain(|dir| *dir != a.as_path());
  fs::write(&created, "new").expect("create deep file");
  expect_change(&created, &dirs).await;
  fs::write(&existing, "after").expect("edit deep file");
  expect_change(&existing, &dirs).await;
  wait_for_snapshot(&watcher, |next, _| {
    has_file(next, &created) && entry(next, &existing) != entry(&files, &existing)
  })
  .await;

  fs::write(&old, "stale").expect("edit old target");
  if shared {
    expect_change(&old, &[&a]).await;
  } else {
    assert!(
      timeout(Duration::from_millis(300), rx.recv())
        .await
        .is_err()
    );
  }
  watcher.close().await.expect("close");
}

#[tokio::test]
async fn directory_link_switches_and_scans_new_target() {
  retarget(false).await;
}

#[tokio::test]
async fn directory_link_preserves_shared_targets() {
  retarget(true).await;
}
