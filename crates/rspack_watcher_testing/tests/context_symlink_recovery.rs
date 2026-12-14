#![cfg(unix)]

use std::{
  fs,
  os::unix::fs::symlink,
  sync::{Arc, Mutex},
  time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, FsWatcherOptions, TimeInfoEntry,
};

#[derive(Clone, Default)]
struct EventRecorder(Arc<Mutex<Vec<String>>>);

impl EventAggregateHandler for EventRecorder {
  fn on_event_handle(&self, changed: FxHashSet<String>, _: FxHashSet<String>) {
    self.0.lock().expect("lock recorder").extend(changed);
  }
}

impl EventHandler for EventRecorder {}

impl EventRecorder {
  fn clear(&self) {
    self.0.lock().expect("lock recorder").clear();
  }

  fn has_changed(&self, path: &Path) -> bool {
    self
      .0
      .lock()
      .expect("lock recorder")
      .iter()
      .any(|entry| Path::new(entry) == path)
  }

  fn snapshot(&self) -> Vec<String> {
    self.0.lock().expect("lock recorder").clone()
  }
}

fn intern(path: impl AsRef<Path>) -> InternedPath {
  InternedPath::from(path.as_ref())
}

fn write_aged(path: &Path, contents: &str) {
  let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  fs::write(path, contents).expect("write aged file");
  fs::File::options()
    .write(true)
    .open(path)
    .expect("open aged file")
    .set_modified(old)
    .expect("set aged mtime");
}

fn new_follow_watcher(ignored: FsWatcherIgnored) -> FsWatcher {
  FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      aggregate_timeout: Some(50),
      ..Default::default()
    },
    ignored,
  )
}

async fn watch_dirs(
  watcher: &FsWatcher,
  recorder: &EventRecorder,
  added: &[&Path],
  removed: &[&Path],
) {
  let to_iter = |paths: &[&Path]| paths.iter().map(intern).collect::<Vec<_>>().into_iter();
  watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (to_iter(added), to_iter(removed)),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;
}

async fn wait_until(mut cond: impl FnMut() -> bool, msg: &str) {
  let deadline = Instant::now() + Duration::from_secs(5);
  while !cond() {
    assert!(Instant::now() < deadline, "timed out waiting for: {msg}");
    tokio::time::sleep(Duration::from_millis(20)).await;
  }
}

fn dir_safe_time(watcher: &FsWatcher, dir: &Path) -> Option<u64> {
  let (_, dir_timestamps) = watcher.collect_time_info_entries();
  dir_timestamps.into_iter().find_map(|(name, entry)| {
    if Path::new(&name) == dir
      && let TimeInfoEntry::OnlySafeTimeEntry { safe_time } = entry
    {
      Some(safe_time)
    } else {
      None
    }
  })
}

fn has_file_entry(watcher: &FsWatcher, file: &Path) -> bool {
  let (file_timestamps, _) = watcher.collect_time_info_entries();
  file_timestamps
    .into_iter()
    .any(|(name, entry)| Path::new(&name) == file && matches!(entry, TimeInfoEntry::Entry { .. }))
}

#[tokio::test]
async fn external_symlinked_directory_deleted_and_recreated_recovers_and_notifies_context() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = fs::canonicalize(tmp.path())
    .expect("canonicalize tempdir")
    .assert_utf8();
  let ctx = root.join("ctx");
  let ext_pkg = root.join("ext_pkg");
  let file_a = ext_pkg.join("a.js");
  let file_b = ext_pkg.join("b.js");

  fs::create_dir_all(&ctx).expect("create ctx");
  fs::create_dir_all(&ext_pkg).expect("create ext_pkg");
  write_aged(&file_a, "v1");
  symlink(&ext_pkg, ctx.join("pkg")).expect("symlink ext_pkg");

  let watcher = new_follow_watcher(Default::default());
  let recorder = EventRecorder::default();
  watch_dirs(&watcher, &recorder, &[&ctx], &[]).await;

  wait_until(
    || has_file_entry(&watcher, &file_a),
    "initial scan should record ext_pkg/a.js",
  )
  .await;
  assert_eq!(watcher.dangling_symlink_count(), 0);
  tokio::time::sleep(Duration::from_millis(250)).await;

  recorder.clear();
  fs::remove_dir_all(&ext_pkg).expect("remove ext_pkg");
  wait_until(
    || recorder.has_changed(&ctx) && watcher.dangling_symlink_count() == 1,
    "deleting external target dir should notify ctx and demote link to dangling",
  )
  .await;
  assert!(
    !has_file_entry(&watcher, &file_a),
    "removed external dir files should be cleared from time_info"
  );

  let safe_before_recreate = dir_safe_time(&watcher, &ctx).unwrap_or(0);
  tokio::time::sleep(Duration::from_millis(50)).await;
  recorder.clear();

  fs::create_dir(&ext_pkg).expect("recreate ext_pkg");
  fs::write(&file_b, "v2").expect("write recreated ext_pkg/b.js");

  wait_until(
    || {
      recorder.has_changed(&ctx)
        && watcher.dangling_symlink_count() == 0
        && has_file_entry(&watcher, &file_b)
    },
    "recreating external target dir should recover watch, scan b.js, and notify ctx",
  )
  .await;
  let safe_after_recreate = dir_safe_time(&watcher, &ctx).unwrap_or(0);
  assert!(
    safe_after_recreate >= safe_before_recreate,
    "ctx safe_time should advance after recreate ({safe_before_recreate} -> {safe_after_recreate})"
  );

  // Subsequent edits inside the recreated directory must keep notifying ctx.
  tokio::time::sleep(Duration::from_millis(50)).await;
  recorder.clear();
  fs::write(&file_b, "v3-edited").expect("edit recreated ext_pkg/b.js");
  wait_until(
    || recorder.has_changed(&ctx),
    &format!(
      "editing recreated ext_pkg/b.js should notify ctx, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn initially_dangling_multilevel_context_symlink_recovers_step_by_step() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = fs::canonicalize(tmp.path())
    .expect("canonicalize tempdir")
    .assert_utf8();
  let ctx = root.join("ctx");
  let ext_root = root.join("ext_root");
  let ext_sub = ext_root.join("sub");
  let ext_pkg = ext_sub.join("pkg");
  let target_file = ext_pkg.join("entry.js");

  fs::create_dir_all(&ctx).expect("create ctx");
  // Three ancestor levels are missing when watch starts; the dangling watch
  // must start at `root` and step down through `ext_root` -> `ext_root/sub` -> `ext_root/sub/pkg`.
  symlink(&ext_pkg, ctx.join("pkg")).expect("symlink nested missing external pkg");

  let watcher = new_follow_watcher(Default::default());
  let recorder = EventRecorder::default();
  watch_dirs(&watcher, &recorder, &[&ctx], &[]).await;

  wait_until(
    || watcher.dangling_symlink_count() == 1,
    "initial scan should register multi-level dangling symlink",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(250)).await;

  recorder.clear();
  fs::create_dir(&ext_root).expect("create ext_root");
  tokio::time::sleep(Duration::from_millis(150)).await;
  fs::create_dir(&ext_sub).expect("create ext_root/sub");
  tokio::time::sleep(Duration::from_millis(150)).await;
  fs::create_dir(&ext_pkg).expect("create ext_root/sub/pkg");
  fs::write(&target_file, "v2-reborn").expect("write entry.js");

  wait_until(
    || {
      recorder.has_changed(&ctx)
        && watcher.dangling_symlink_count() == 0
        && has_file_entry(&watcher, &target_file)
    },
    "step-by-step multi-level creation should advance watch, recover ext_pkg, and notify ctx",
  )
  .await;

  tokio::time::sleep(Duration::from_millis(150)).await;
  recorder.clear();
  fs::write(&target_file, "v3-edited").expect("edit entry.js");
  wait_until(
    || recorder.has_changed(&ctx),
    "editing file in multi-level recovered target dir should notify ctx",
  )
  .await;

  watcher.close().await.expect("close watcher");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn external_symlinked_directory_ancestor_deleted_and_multilevel_recreated_recovers() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = fs::canonicalize(tmp.path())
    .expect("canonicalize tempdir")
    .assert_utf8();
  let ctx = root.join("ctx");
  let ext_root = root.join("ext_root");
  let ext_sub = ext_root.join("sub");
  let ext_pkg = ext_sub.join("pkg");
  let target_file = ext_pkg.join("entry.js");

  fs::create_dir_all(&ctx).expect("create ctx");
  fs::create_dir_all(&ext_pkg).expect("create ext_root/sub/pkg");
  write_aged(&target_file, "v1");
  symlink(&ext_pkg, ctx.join("pkg")).expect("symlink nested external pkg");

  let watcher = new_follow_watcher(Default::default());
  let recorder = EventRecorder::default();
  watch_dirs(&watcher, &recorder, &[&ctx], &[]).await;

  wait_until(
    || has_file_entry(&watcher, &target_file),
    "initial scan should record ext_root/sub/pkg/entry.js",
  )
  .await;

  recorder.clear();
  fs::remove_dir_all(&ext_root).expect("remove entire ext_root ancestor");
  wait_until(
    || recorder.has_changed(&ctx) && watcher.dangling_symlink_count() == 1,
    "deleting ancestor ext_root should notify ctx and register dangling symlink",
  )
  .await;

  tokio::time::sleep(Duration::from_millis(50)).await;
  recorder.clear();
  fs::create_dir(&ext_root).expect("recreate ext_root");
  tokio::time::sleep(Duration::from_millis(120)).await;
  fs::create_dir(&ext_sub).expect("recreate ext_root/sub");
  tokio::time::sleep(Duration::from_millis(120)).await;
  fs::create_dir(&ext_pkg).expect("recreate ext_root/sub/pkg");
  fs::write(&target_file, "v2-reborn").expect("write recreated entry.js");

  wait_until(
    || {
      recorder.has_changed(&ctx)
        && watcher.dangling_symlink_count() == 0
        && has_file_entry(&watcher, &target_file)
    },
    "multi-level recreate should advance watch, recover ext_pkg, and notify ctx",
  )
  .await;

  tokio::time::sleep(Duration::from_millis(50)).await;
  recorder.clear();
  fs::write(&target_file, "v3-edited").expect("edit reborn entry.js");
  wait_until(
    || recorder.has_changed(&ctx),
    "editing file in multi-level recreated target dir should notify ctx",
  )
  .await;

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn initially_dangling_context_symlink_recovers_when_target_directory_appears() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = fs::canonicalize(tmp.path())
    .expect("canonicalize tempdir")
    .assert_utf8();
  let ctx = root.join("ctx");
  let ext_pkg = root.join("ext_pkg");
  let target_file = ext_pkg.join("index.js");

  fs::create_dir_all(&ctx).expect("create ctx");
  // Target directory does NOT exist yet when watch starts.
  symlink(&ext_pkg, ctx.join("pkg")).expect("create dangling dir symlink");

  let watcher = new_follow_watcher(Default::default());
  let recorder = EventRecorder::default();
  watch_dirs(&watcher, &recorder, &[&ctx], &[]).await;

  wait_until(
    || watcher.dangling_symlink_count() == 1,
    "initial scan should register dangling context symlink",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(250)).await;

  tokio::time::sleep(Duration::from_millis(50)).await;
  recorder.clear();
  fs::create_dir(&ext_pkg).expect("materialize ext_pkg");
  fs::write(&target_file, "appeared").expect("write ext_pkg/index.js");

  wait_until(
    || {
      recorder.has_changed(&ctx)
        && watcher.dangling_symlink_count() == 0
        && has_file_entry(&watcher, &target_file)
    },
    "materializing dangling symlink target dir should attach, scan, and notify ctx",
  )
  .await;

  tokio::time::sleep(Duration::from_millis(50)).await;
  recorder.clear();
  fs::write(&target_file, "edited-after-appear").expect("edit index.js");
  wait_until(
    || recorder.has_changed(&ctx),
    "subsequent edit inside appeared target dir should notify ctx",
  )
  .await;

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn initially_dangling_context_symlink_recovers_when_target_file_appears() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = fs::canonicalize(tmp.path())
    .expect("canonicalize tempdir")
    .assert_utf8();
  let ctx = root.join("ctx");
  let ext_dir = root.join("ext_dir");
  let target_file = ext_dir.join("target.js");

  fs::create_dir_all(&ctx).expect("create ctx");
  // Both ext_dir and target.js are absent when watch starts.
  symlink(&target_file, ctx.join("link.js")).expect("create dangling file symlink");

  let watcher = new_follow_watcher(Default::default());
  let recorder = EventRecorder::default();
  watch_dirs(&watcher, &recorder, &[&ctx], &[]).await;

  wait_until(
    || watcher.dangling_symlink_count() == 1,
    "initial scan should register dangling file symlink",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(250)).await;

  tokio::time::sleep(Duration::from_millis(50)).await;
  recorder.clear();
  fs::create_dir(&ext_dir).expect("create ext_dir");
  tokio::time::sleep(Duration::from_millis(120)).await;
  fs::write(&target_file, "file-v1").expect("create ext_dir/target.js");

  wait_until(
    || recorder.has_changed(&ctx) && watcher.dangling_symlink_count() == 0,
    "creating dangling symlink target file should re-bind and notify ctx",
  )
  .await;

  tokio::time::sleep(Duration::from_millis(50)).await;
  recorder.clear();
  fs::write(&target_file, "file-v2").expect("edit ext_dir/target.js");
  wait_until(
    || recorder.has_changed(&ctx),
    "editing newly appeared file symlink target should notify ctx",
  )
  .await;

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn external_file_symlink_parent_dir_deleted_and_recreated_recovers() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = fs::canonicalize(tmp.path())
    .expect("canonicalize tempdir")
    .assert_utf8();
  let ctx = root.join("ctx");
  let ext_sub = root.join("ext_sub");
  let target_file = ext_sub.join("target.js");

  fs::create_dir_all(&ctx).expect("create ctx");
  fs::create_dir_all(&ext_sub).expect("create ext_sub");
  write_aged(&target_file, "v1");
  symlink(&target_file, ctx.join("link.js")).expect("symlink target.js");

  let watcher = new_follow_watcher(Default::default());
  let recorder = EventRecorder::default();
  watch_dirs(&watcher, &recorder, &[&ctx], &[]).await;

  wait_until(
    || has_file_entry(&watcher, &target_file),
    "initial scan should record ext_sub/target.js",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(250)).await;

  recorder.clear();
  fs::remove_dir_all(&ext_sub).expect("remove ext_sub");
  wait_until(
    || recorder.has_changed(&ctx) && watcher.dangling_symlink_count() == 1,
    "removing file symlink owner dir should notify ctx and demote link to dangling",
  )
  .await;

  tokio::time::sleep(Duration::from_millis(50)).await;
  recorder.clear();
  fs::create_dir(&ext_sub).expect("recreate ext_sub");
  tokio::time::sleep(Duration::from_millis(120)).await;
  fs::write(&target_file, "v2-recreated").expect("recreate target.js");

  wait_until(
    || recorder.has_changed(&ctx) && watcher.dangling_symlink_count() == 0,
    "recreating file symlink owner dir and target file should recover and notify ctx",
  )
  .await;

  tokio::time::sleep(Duration::from_millis(50)).await;
  recorder.clear();
  fs::write(&target_file, "v3-edited").expect("edit recreated target.js");
  wait_until(
    || recorder.has_changed(&ctx),
    "editing file after parent dir recreate should notify ctx",
  )
  .await;

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn dangling_context_symlinks_clean_up_and_skip_ignored_or_cycles() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = fs::canonicalize(tmp.path())
    .expect("canonicalize tempdir")
    .assert_utf8();
  let ctx = root.join("ctx");
  let ignored_target = root.join("ignored_ext").join("pkg");
  let missing_a = root.join("missing_a");
  let missing_b = root.join("missing_b");

  fs::create_dir_all(&ctx).expect("create ctx");
  // Ignored dangling symlink and cyclic symlinks must NOT register in dangling_symlinks.
  symlink(&ignored_target, ctx.join("ignored_link")).expect("ignored dangling link");
  symlink(ctx.join("cycle_b"), ctx.join("cycle_a")).expect("cycle_a -> cycle_b");
  symlink(ctx.join("cycle_a"), ctx.join("cycle_b")).expect("cycle_b -> cycle_a");

  // Two aliases in ctx pointing to the same missing target.
  let link1 = ctx.join("link1");
  let link2 = ctx.join("link2");
  symlink(&missing_a, &link1).expect("link1 -> missing_a");
  symlink(&missing_a, &link2).expect("link2 -> missing_a");

  let watcher = new_follow_watcher(FsWatcherIgnored::Path("**/ignored_ext/**".to_string()));
  let recorder = EventRecorder::default();
  watch_dirs(&watcher, &recorder, &[&ctx], &[]).await;

  wait_until(
    || watcher.dangling_symlink_count() == 1,
    "only missing_a should be tracked (ignored and cyclic links skipped)",
  )
  .await;

  // Deleting one of two aliases keeps missing_a tracked.
  fs::remove_file(&link1).expect("remove link1");
  tokio::time::sleep(Duration::from_millis(150)).await;
  assert_eq!(
    watcher.dangling_symlink_count(),
    1,
    "remaining link2 must keep missing_a tracked"
  );

  // Deleting the second alias removes missing_a completely.
  fs::remove_file(&link2).expect("remove link2");
  wait_until(
    || watcher.dangling_symlink_count() == 0,
    "removing last alias should clear dangling_symlinks",
  )
  .await;

  // Creating a live dangling symlink registers it, and unwatching ctx clears it.
  symlink(&missing_b, ctx.join("link3")).expect("live dangling link3 -> missing_b");
  wait_until(
    || watcher.dangling_symlink_count() == 1,
    "live dangling symlink should register missing_b",
  )
  .await;

  watch_dirs(&watcher, &recorder, &[], &[&ctx]).await;
  assert_eq!(
    watcher.dangling_symlink_count(),
    0,
    "unwatching ctx must clean up all dangling symlink entries"
  );

  watcher.close().await.expect("close watcher");
}
