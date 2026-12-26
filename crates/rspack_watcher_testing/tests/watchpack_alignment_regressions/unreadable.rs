use std::os::unix::fs::PermissionsExt;

use super::*;

struct RestoreAccess<'a>(&'a Path, fs::Permissions);

impl Drop for RestoreAccess<'_> {
  fn drop(&mut self) {
    fs::set_permissions(self.0, self.1.clone()).expect("restore directory access");
  }
}

fn deny_listing(dir: &Path) -> RestoreAccess<'_> {
  let restore = RestoreAccess(
    dir,
    fs::metadata(dir).expect("stat directory").permissions(),
  );
  fs::set_permissions(dir, fs::Permissions::from_mode(0o111)).expect("deny readdir");
  restore
}

#[tokio::test]
async fn polling_reports_only_entries_lost_when_a_child_becomes_unreadable() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let src = tmp
    .path()
    .canonicalize()
    .expect("resolve src")
    .assert_utf8();
  let empty = src.join("empty");
  let child = src.join("child");
  let nested = child.join("nested");
  let file = child.join("index.js");
  let other = child.join("other.js");
  fs::create_dir(&empty).expect("create empty directory");
  fs::create_dir_all(&nested).expect("create nested directory");
  fs::write(&file, "one").expect("write index");
  fs::write(&other, "two").expect("write other");

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      poll_interval: Some(30),
      aggregate_timeout: Some(40),
      ..Default::default()
    },
    FsWatcherIgnored::None,
  );
  let recorder = RecordingHandler::default();
  watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (std::iter::once(intern(&src)), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now() + Duration::from_secs(60),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  let tracked = |path: &Path| {
    watcher
      .collect_time_info_entries()
      .0
      .iter()
      .any(|(p, _)| p == path.as_str())
  };
  wait_until(|| tracked(&file) && tracked(&empty), "initial nested scan").await;
  let locked = (deny_listing(&empty), deny_listing(&child));
  if fs::read_dir(&child).is_ok() {
    // Privileged users can still list the directory.
    watcher.close().await.expect("close watcher");
    return;
  }

  wait_until(
    || !tracked(&file) && !recorder.snapshot_all().agg_changed.is_empty(),
    "report lost entries",
  )
  .await;
  // Let subsequent polls run while both directories are still unreadable.
  sleep(Duration::from_millis(120)).await;
  let mut lost = recorder.snapshot_all();
  lost.context_removals.sort();
  assert_eq!(
    lost.context_removals,
    [file.as_str(), nested.as_str(), other.as_str()]
  );
  assert_eq!(lost.agg_changed, [src.as_str()]);
  assert!(
    lost.raw_changes.is_empty() && lost.raw_deletes.is_empty() && lost.agg_deleted.is_empty()
  );

  recorder.clear();
  drop(locked);
  wait_until(
    || tracked(&file) && !recorder.snapshot_all().agg_changed.is_empty(),
    "rescan after recovery",
  )
  .await;
  recorder.clear();
  fs::write(&file, "updated").expect("edit recovered file");
  wait_until(
    || {
      recorder
        .snapshot_all()
        .raw_changes
        .iter()
        .any(|p| p == file.as_str())
    },
    "edit after recovery",
  )
  .await;
  watcher.close().await.expect("close watcher");
}
