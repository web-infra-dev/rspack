use std::{
  fs,
  time::{Duration, Instant, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
  testing::{ScanHarness, has_parent_guard, sub_count, watcher_counts},
};

#[derive(Clone, Default)]
struct NoopHandler;
impl EventAggregateHandler for NoopHandler {
  fn on_event_handle(
    &self,
    _: rspack_util::fx_hash::FxHashSet<String>,
    _: rspack_util::fx_hash::FxHashSet<String>,
  ) {
  }
}
impl EventHandler for NoopHandler {}

fn intern(path: impl AsRef<Path>) -> InternedPath {
  InternedPath::from(path.as_ref())
}

#[cfg(unix)]
struct RestorePermissionsOnDrop(rspack_paths::Utf8PathBuf, u32);

#[cfg(unix)]
impl Drop for RestorePermissionsOnDrop {
  fn drop(&mut self) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(self.1));
  }
}

#[cfg(unix)]
#[tokio::test]
async fn parent_guard_mounts_only_on_gone_and_not_on_eacces() {
  use std::os::unix::fs::PermissionsExt;

  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let locked = root.join("locked");
  let missing = root.join("missing");
  fs::create_dir(&locked).expect("create locked");

  let _restore = RestorePermissionsOnDrop(locked.clone(), 0o700);
  fs::set_permissions(&locked, fs::Permissions::from_mode(0o111)).expect("chmod 0o111");
  if fs::read_dir(&locked).is_ok() {
    return;
  }

  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let locked_p = intern(&locked);
  let missing_p = intern(&missing);
  let delta = harness
    .update(
      (vec![], vec![]),
      (vec![locked_p.clone(), missing_p.clone()], vec![]),
      (vec![], vec![]),
      SystemTime::now(),
    )
    .await
    .expect("watch locked and missing");
  let _ = harness
    .scan_directory_tree(delta.dirs_to_scan, true, None)
    .await;

  assert!(harness.is_absent_dir(&missing_p));
  assert!(harness.has_parent_guard(&missing_p));
  assert!(!harness.is_absent_dir(&locked_p));
  assert!(!harness.has_parent_guard(&locked_p));

  harness
    .update(
      (vec![], vec![]),
      (vec![], vec![locked_p, missing_p]),
      (vec![], vec![]),
      SystemTime::now(),
    )
    .await
    .expect("unwatch both");
  assert_eq!(harness.watcher_counts(), (0, (0, 0)));
  assert_eq!(harness.sub_count(), 0);
}

#[tokio::test]
async fn parent_guard_releases_on_recovery_and_on_external_unwatch() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let absent_a = root.join("absent_a");
  let absent_b = root.join("absent_b");
  let absent_a_p = intern(&absent_a);
  let absent_b_p = intern(&absent_b);

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(20),
      follow_symlinks: false,
      ..Default::default()
    },
    FsWatcherIgnored::None,
  );
  watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (
        vec![absent_a_p.clone(), absent_b_p.clone()].into_iter(),
        std::iter::empty(),
      ),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(NoopHandler),
      Box::new(NoopHandler),
    )
    .await;

  assert!(has_parent_guard(&watcher, &absent_a_p));
  assert!(has_parent_guard(&watcher, &absent_b_p));

  fs::create_dir(&absent_a).expect("create absent_a");
  let deadline = Instant::now() + Duration::from_secs(5);
  while has_parent_guard(&watcher, &absent_a_p) {
    assert!(
      Instant::now() < deadline,
      "ParentGuard should release once real directory recovers"
    );
    tokio::time::sleep(Duration::from_millis(15)).await;
  }
  assert!(has_parent_guard(&watcher, &absent_b_p));

  watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), vec![absent_a_p, absent_b_p].into_iter()),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(NoopHandler),
      Box::new(NoopHandler),
    )
    .await;

  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
  assert_eq!(sub_count(&watcher), 0);
  watcher.close().await.expect("close watcher");
}

#[cfg(unix)]
#[tokio::test]
async fn symlink_dir_parent_guard_released_when_unwatched() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let target = root.join("target");
  let link = root.join("link");
  fs::create_dir(&target).expect("create target");
  std::os::unix::fs::symlink(&target, &link).expect("create symlink");
  let link_p = intern(&link);

  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let delta = harness
    .update(
      (vec![], vec![]),
      (vec![link_p.clone()], vec![]),
      (vec![], vec![]),
      SystemTime::now(),
    )
    .await
    .expect("watch symlink dir");
  let _ = harness
    .scan_directory_tree(delta.dirs_to_scan, true, None)
    .await;

  assert!(harness.has_parent_guard(&link_p));
  assert_eq!(harness.watcher_counts().0, 2);

  harness
    .update(
      (vec![], vec![]),
      (vec![], vec![link_p]),
      (vec![], vec![]),
      SystemTime::now(),
    )
    .await
    .expect("unwatch symlink dir");

  assert_eq!(harness.watcher_counts(), (0, (0, 0)));
  assert_eq!(harness.sub_count(), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn missing_dir_and_symlink_file_target_edges_reclaim_all_nodes_and_subs() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let missing_dir = root.join("missing_dir");
  let ctx_dir = root.join("ctx");
  let external_dir = root.join("external");
  let real_file = external_dir.join("real.js");
  let link_file = ctx_dir.join("link.js");
  fs::create_dir(&missing_dir).expect("create missing_dir");
  fs::create_dir(&ctx_dir).expect("create ctx_dir");
  fs::create_dir(&external_dir).expect("create external_dir");
  fs::write(&real_file, "hello").expect("write real_file");
  std::os::unix::fs::symlink(&real_file, &link_file).expect("symlink file");

  let missing_dir_p = intern(&missing_dir);
  let ctx_dir_p = intern(&ctx_dir);

  let harness = ScanHarness::new(FsWatcherIgnored::None, true);
  let delta = harness
    .update(
      (vec![], vec![]),
      (vec![ctx_dir_p.clone()], vec![]),
      (vec![missing_dir_p.clone()], vec![]),
      SystemTime::now(),
    )
    .await
    .expect("watch missing_dir and ctx_dir");
  let _ = harness
    .scan_directory_tree(delta.dirs_to_scan, true, None)
    .await;

  assert!(harness.sub_count() >= 3);

  harness
    .update(
      (vec![], vec![]),
      (vec![], vec![ctx_dir_p]),
      (vec![], vec![missing_dir_p]),
      SystemTime::now(),
    )
    .await
    .expect("unwatch all");

  assert_eq!(harness.watcher_counts(), (0, (0, 0)));
  assert_eq!(harness.sub_count(), 0);
}
