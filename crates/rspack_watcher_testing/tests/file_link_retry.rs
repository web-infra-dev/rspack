#![cfg(target_os = "linux")]

use std::{
  fs,
  os::unix::fs::{PermissionsExt, symlink},
  time::{Duration, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{EventAggregateHandler, EventHandler, FsWatcher, FsWatcherOptions};
use tokio::{sync::mpsc, time::timeout};

struct Events(mpsc::UnboundedSender<Result<FxHashSet<String>, String>>);

impl EventHandler for Events {}

impl EventAggregateHandler for Events {
  fn on_event_handle(&self, changed: FxHashSet<String>, _: FxHashSet<String>) {
    let _ = self.0.send(Ok(changed));
  }

  fn on_error(&self, error: rspack_error::Error) {
    let _ = self.0.send(Err(error.to_string()));
  }
}

#[tokio::test]
async fn same_target_link_event_retries_failed_watch_and_initial_scan() {
  let tmp = tempfile::tempdir().unwrap();
  let root = tmp.path().canonicalize().unwrap().assert_utf8();
  let src = root.join("src");
  let pkg = root.join("pkg");
  let entry = src.join("entry.js");
  let staged = src.join(".next");
  let old = src.join("old.js");
  let new = pkg.join("new.js");
  fs::create_dir(&src).unwrap();
  fs::create_dir(&pkg).unwrap();
  fs::write(&old, "old").unwrap();
  fs::write(&new, "new").unwrap();
  symlink(&old, &entry).unwrap();

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      ..Default::default()
    },
    Default::default(),
  );
  let (tx, mut rx) = mpsc::unbounded_channel();
  let watch = |initial: bool| {
    watcher.watch(
      (
        initial
          .then(|| InternedPath::from(entry.as_path()))
          .into_iter(),
        std::iter::empty(),
      ),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      UNIX_EPOCH,
      Box::new(Events(tx.clone())),
      Box::new(Events(tx.clone())),
    )
  };
  watch(true).await;
  let mut next = async || {
    timeout(Duration::from_secs(5), rx.recv())
      .await
      .unwrap()
      .unwrap()
  };
  let replace = || {
    symlink(&new, &staged).unwrap();
    fs::rename(&staged, &entry).unwrap();
  };
  assert!(next().await.unwrap().contains(entry.as_str()));

  // Allow stat through the link but deny inotify_add_watch on the target directory.
  fs::set_permissions(&pkg, fs::Permissions::from_mode(0o111)).unwrap();
  let can_read = fs::read_dir(&pkg).is_ok();
  replace();
  let first = next().await;
  watch(false).await;
  let result = next().await;
  let failed = result.is_err();
  fs::set_permissions(&pkg, fs::Permissions::from_mode(0o700)).unwrap();
  assert_eq!(failed, !can_read);
  if can_read {
    assert!(result.unwrap().contains(entry.as_str()));
  }
  assert!(first.unwrap().contains(entry.as_str()));
  replace();
  assert!(next().await.unwrap().contains(entry.as_str()));
  watch(false).await;
  if failed {
    assert!(next().await.unwrap().contains(entry.as_str()));
  }
  assert!(
    !rspack_watcher::testing::directory_watcher_has_no_files(&watcher, &pkg.into()),
    "new target was not scanned"
  );
  fs::write(&new, "edited").unwrap();
  assert!(next().await.unwrap().contains(entry.as_str()));
  watcher.close().await.unwrap();
}
