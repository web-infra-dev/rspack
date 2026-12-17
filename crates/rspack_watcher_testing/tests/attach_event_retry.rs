#![cfg(target_os = "linux")]

use std::{
  fs,
  iter::empty,
  os::unix::fs::{PermissionsExt, symlink},
  time::{Duration, SystemTime, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{EventAggregateHandler, EventHandler, FsWatcher, FsWatcherOptions};
use tokio::{sync::mpsc, time::timeout};

type Paths = FxHashSet<String>;
struct Events(mpsc::UnboundedSender<Result<(Paths, Paths), String>>);

impl EventHandler for Events {}

impl EventAggregateHandler for Events {
  fn on_event_handle(&self, changed: Paths, removed: Paths) {
    self.0.send(Ok((changed, removed))).expect("batch");
  }

  fn on_error(&self, error: rspack_error::Error) {
    self.0.send(Err(error.to_string())).expect("error");
  }
}

enum Retry {
  Keep,
  Unsubscribe,
  Retarget,
}

#[tokio::test]
async fn empty_retry_sends_warm_target_change_once() {
  check(Retry::Keep).await;
}

#[tokio::test]
async fn retry_drops_change_for_removed_subscription() {
  check(Retry::Unsubscribe).await;
}

#[tokio::test]
async fn retry_drops_change_for_previous_target() {
  check(Retry::Retarget).await;
}

async fn check(retry: Retry) {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp.path().canonicalize().expect("root").assert_utf8();
  let blocked = root.join("blocked");
  let marker = blocked.join("extra");
  let link = root.join("app/link");
  let old = root.join("app/old");
  let target = root.join("warm/target");
  let sibling = root.join("warm/sibling");
  for dir in ["app", "warm", "blocked"] {
    fs::create_dir(root.join(dir)).expect("mkdir");
  }
  for file in [&old, &target, &sibling] {
    fs::write(file, "initial").expect("write");
  }
  fs::File::open(&old)
    .expect("open old target")
    .set_modified(UNIX_EPOCH + Duration::from_millis(1))
    .expect("age old target");
  symlink(&old, &link).expect("link");
  let replace = |path: &Utf8Path| {
    let staged = link.with_file_name("next");
    symlink(path, &staged).expect("stage");
    fs::rename(staged, &link).expect("replace");
  };
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      ..Default::default()
    },
    Default::default(),
  );
  let (tx, mut rx) = mpsc::unbounded_channel();
  let watch = |add: &[&Utf8Path], remove: bool, other: bool, start| {
    watcher.watch(
      (
        add.iter().copied().map(InternedPath::from),
        remove.then(|| InternedPath::from(&link)).into_iter(),
      ),
      (empty(), empty()),
      (
        other.then(|| InternedPath::from(&marker)).into_iter(),
        empty(),
      ),
      start,
      Box::new(Events(tx.clone())),
      Box::new(Events(tx.clone())),
    )
  };
  let changed = |paths: &[&Utf8Path]| {
    Ok((
      paths.iter().map(|p| p.to_string()).collect(),
      Paths::default(),
    ))
  };
  let mut next = async || {
    timeout(Duration::from_secs(3), rx.recv())
      .await
      .expect("expected watch callback")
      .expect("channel")
  };
  watch(&[&link, &sibling], false, false, UNIX_EPOCH).await;
  assert_eq!(next().await, changed(&[&link, &sibling]));
  replace(&target);
  assert_eq!(next().await, changed(&[&link]));

  // The sibling keeps the target's directory scanned. Only the unrelated watch fails.
  fs::set_permissions(&blocked, fs::Permissions::from_mode(0o111)).expect("deny read");
  let can_read = fs::read_dir(&blocked).is_ok();
  let start = UNIX_EPOCH + Duration::from_secs(1);
  watch(&[], false, true, start).await;
  let first = next().await;
  if can_read {
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0o700)).expect("restore access");
    assert_eq!(first, changed(&[&link]));
  } else {
    assert!(
      first
        .expect_err("watch registration")
        .contains("Permission denied")
    );
    watch(&[], false, false, start).await;
    assert!(next().await.is_err(), "registration still denied");
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0o700)).expect("restore access");
    if matches!(retry, Retry::Retarget) {
      replace(&old);
      assert_eq!(next().await, changed(&[&link]));
    }
    watch(
      &[],
      matches!(retry, Retry::Unsubscribe),
      false,
      SystemTime::now(),
    )
    .await;
    if matches!(retry, Retry::Keep) {
      assert_eq!(next().await, changed(&[&link]));
    }
  }
  watch(&[], false, false, SystemTime::now()).await;
  fs::write(&marker, "registered").expect("write marker");
  assert_eq!(next().await, changed(&[&marker]));
  watcher.close().await.expect("close");
}
