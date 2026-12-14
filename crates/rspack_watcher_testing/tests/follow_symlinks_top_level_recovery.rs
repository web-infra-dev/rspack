#![cfg(unix)]

use std::{
  fs,
  os::unix::fs::symlink,
  sync::{Arc, Mutex},
  time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{EventAggregateHandler, EventHandler, FsWatcher, FsWatcherOptions};

#[derive(Clone, Default)]
struct EventRecorder {
  changed: Arc<Mutex<Vec<String>>>,
  removed: Arc<Mutex<Vec<String>>>,
}

impl EventAggregateHandler for EventRecorder {
  fn on_event_handle(&self, changed: FxHashSet<String>, removed: FxHashSet<String>) {
    self.changed.lock().expect("lock changed").extend(changed);
    self.removed.lock().expect("lock removed").extend(removed);
  }
}

impl EventHandler for EventRecorder {}

impl EventRecorder {
  fn clear(&self) {
    self.changed.lock().expect("lock changed").clear();
    self.removed.lock().expect("lock removed").clear();
  }

  fn has_changed(&self, path: &Path) -> bool {
    self
      .changed
      .lock()
      .expect("lock changed")
      .iter()
      .any(|entry| Path::new(entry) == path)
  }

  fn has_removed(&self, path: &Path) -> bool {
    self
      .removed
      .lock()
      .expect("lock removed")
      .iter()
      .any(|entry| Path::new(entry) == path)
  }

  fn has_any(&self, path: &Path) -> bool {
    self.has_changed(path) || self.has_removed(path)
  }

  fn snapshot(&self) -> (Vec<String>, Vec<String>) {
    (
      self.changed.lock().expect("lock changed").clone(),
      self.removed.lock().expect("lock removed").clone(),
    )
  }
}

fn intern(path: impl AsRef<Path>) -> InternedPath {
  InternedPath::from(path.as_ref())
}

fn write_aged(path: &Path, contents: &str) {
  let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  if let Some(parent) = path.parent() {
    fs::create_dir_all(parent).expect("create parent dir");
  }
  fs::write(path, contents).expect("write aged file");
  fs::File::options()
    .write(true)
    .open(path)
    .expect("open aged file")
    .set_modified(old)
    .expect("set aged mtime");
}

fn new_follow_watcher() -> FsWatcher {
  FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      aggregate_timeout: Some(50),
      ..Default::default()
    },
    Default::default(),
  )
}

#[allow(clippy::too_many_arguments)]
async fn watch_all(
  watcher: &FsWatcher,
  recorder: &EventRecorder,
  files_added: &[&Path],
  files_removed: &[&Path],
  dirs_added: &[&Path],
  dirs_removed: &[&Path],
  missing_added: &[&Path],
  missing_removed: &[&Path],
) {
  watcher
    .watch(
      (
        files_added.iter().map(intern),
        files_removed.iter().map(intern),
      ),
      (
        dirs_added.iter().map(intern),
        dirs_removed.iter().map(intern),
      ),
      (
        missing_added.iter().map(intern),
        missing_removed.iter().map(intern),
      ),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;
}

async fn wait_until(mut cond: impl FnMut() -> bool, msg: &str) {
  let deadline = Instant::now() + Duration::from_secs(5);
  while Instant::now() < deadline {
    if cond() {
      return;
    }
    tokio::time::sleep(Duration::from_millis(20)).await;
  }
  assert!(cond(), "{msg}");
}

#[tokio::test]
async fn top_level_directory_symlink_target_deleted_and_recreated_recovers() {
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let app = root.join("app");
  let ext_pkg = root.join("ext/pkg");
  let ext_file = ext_pkg.join("a.js");
  let ctx_link = app.join("linked-dir");

  fs::create_dir_all(&app).expect("create app");
  write_aged(&ext_file, "export const a = 1;\n");
  symlink(&ext_pkg, &ctx_link).expect("symlink ctx_link -> ext/pkg");
  tokio::time::sleep(Duration::from_millis(300)).await;

  let watcher = new_follow_watcher();
  let recorder = EventRecorder::default();
  watch_all(&watcher, &recorder, &[], &[], &[&ctx_link], &[], &[], &[]).await;
  tokio::time::sleep(Duration::from_millis(300)).await;

  // Delete the external target directory while the symlink itself stays intact.
  recorder.clear();
  fs::remove_dir_all(&ext_pkg).expect("remove ext/pkg");
  wait_until(
    || recorder.has_any(&ctx_link),
    &format!(
      "top-level dir symlink notified on target deletion, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  // Recreate the target directory (empty first), then create and edit a file inside.
  recorder.clear();
  fs::create_dir_all(&ext_pkg).expect("recreate ext/pkg");
  wait_until(
    || recorder.has_changed(&ctx_link),
    &format!(
      "top-level dir symlink notified when target recreated, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  recorder.clear();
  let ext_b = ext_pkg.join("b.js");
  fs::write(&ext_b, "export const b = 1;\n").expect("create b.js");
  wait_until(
    || recorder.has_changed(&ctx_link),
    &format!(
      "top-level dir symlink notified on create inside recreated target, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  recorder.clear();
  fs::write(&ext_b, "export const b = 2;\n").expect("edit b.js");
  wait_until(
    || recorder.has_changed(&ctx_link),
    &format!(
      "top-level dir symlink notified on edit inside recreated target, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  watch_all(&watcher, &recorder, &[], &[], &[], &[&ctx_link], &[], &[]).await;
  assert_eq!(watcher.index_sizes(), (0, 0));
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn top_level_directory_symlink_initially_dangling_recovers_step_by_step() {
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let app = root.join("app");
  let ext = root.join("ext");
  let ext_sub = ext.join("sub");
  let ext_pkg = ext_sub.join("pkg");
  let ctx_link = app.join("linked-dir");

  fs::create_dir_all(&app).expect("create app");
  fs::create_dir_all(&ext).expect("create ext");
  symlink(&ext_pkg, &ctx_link).expect("create dangling dir symlink");
  tokio::time::sleep(Duration::from_millis(300)).await;

  let watcher = new_follow_watcher();
  let recorder = EventRecorder::default();
  watch_all(&watcher, &recorder, &[], &[], &[&ctx_link], &[], &[], &[]).await;
  tokio::time::sleep(Duration::from_millis(300)).await;

  fs::create_dir(&ext_sub).expect("create intermediate sub");
  tokio::time::sleep(Duration::from_millis(250)).await;

  recorder.clear();
  fs::create_dir(&ext_pkg).expect("create target pkg");
  wait_until(
    || recorder.has_changed(&ctx_link),
    &format!(
      "initially dangling top-level dir symlink notified on target appearance, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  recorder.clear();
  let target_file = ext_pkg.join("mod.js");
  fs::write(&target_file, "export const m = 1;\n").expect("create mod.js");
  wait_until(
    || recorder.has_changed(&ctx_link),
    &format!(
      "recovered top-level dir symlink notified on new file inside target, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  watch_all(&watcher, &recorder, &[], &[], &[], &[&ctx_link], &[], &[]).await;
  assert_eq!(watcher.index_sizes(), (0, 0));
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn top_level_file_symlink_target_dir_deleted_and_recreated_recovers() {
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let app = root.join("app");
  let ext_pkg = root.join("ext/pkg");
  let real_file = ext_pkg.join("real.js");
  let entry_link = app.join("entry.js");

  fs::create_dir_all(&app).expect("create app");
  write_aged(&real_file, "export const v = 1;\n");
  symlink(&real_file, &entry_link).expect("symlink entry.js -> ext/pkg/real.js");
  tokio::time::sleep(Duration::from_millis(300)).await;

  let watcher = new_follow_watcher();
  let recorder = EventRecorder::default();
  watch_all(&watcher, &recorder, &[&entry_link], &[], &[], &[], &[], &[]).await;
  tokio::time::sleep(Duration::from_millis(300)).await;

  // Delete the entire external target directory; symlink remains untouched.
  recorder.clear();
  fs::remove_dir_all(&ext_pkg).expect("remove ext/pkg");
  wait_until(
    || recorder.has_removed(&entry_link) || recorder.has_changed(&entry_link),
    &format!(
      "top-level file symlink notified when target dir deleted, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  // Recreate the target directory empty first so the watcher must re-arm its OS watch.
  fs::create_dir_all(&ext_pkg).expect("recreate empty ext/pkg");
  tokio::time::sleep(Duration::from_millis(250)).await;

  recorder.clear();
  fs::write(&real_file, "export const v = 2;\n").expect("recreate real.js");
  wait_until(
    || recorder.has_changed(&entry_link),
    &format!(
      "top-level file symlink notified when target file recreated, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  recorder.clear();
  fs::write(&real_file, "export const v = 3;\n").expect("edit recreated real.js");
  wait_until(
    || recorder.has_changed(&entry_link),
    &format!(
      "top-level file symlink notified on subsequent edit after recreation, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  watch_all(&watcher, &recorder, &[], &[&entry_link], &[], &[], &[], &[]).await;
  assert_eq!(watcher.index_sizes(), (0, 0));
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn top_level_file_symlink_target_dir_replaced_with_aged_file_recovers() {
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let app = root.join("app");
  let ext_pkg = root.join("ext/pkg");
  let real_file = ext_pkg.join("real.js");
  let staging = root.join("staging-pkg");
  let entry_link = app.join("entry.js");

  fs::create_dir_all(&app).expect("create app");
  write_aged(&real_file, "export const v = 1;\n");
  write_aged(&staging.join("real.js"), "export const v = 2;\n");
  symlink(&real_file, &entry_link).expect("symlink entry.js -> ext/pkg/real.js");
  tokio::time::sleep(Duration::from_millis(300)).await;

  let watcher = new_follow_watcher();
  let recorder = EventRecorder::default();
  watch_all(&watcher, &recorder, &[&entry_link], &[], &[], &[], &[], &[]).await;
  tokio::time::sleep(Duration::from_millis(300)).await;

  recorder.clear();
  fs::remove_dir_all(&ext_pkg).expect("remove ext/pkg");
  wait_until(
    || recorder.has_any(&entry_link),
    "top-level file symlink notified on target dir removal",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  // Atomically move a pre-populated directory with an aged real.js into place.
  recorder.clear();
  fs::rename(&staging, &ext_pkg).expect("move staging into ext/pkg");
  wait_until(
    || recorder.has_changed(&entry_link),
    &format!(
      "top-level file symlink notified when directory with aged target moved back, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  recorder.clear();
  fs::write(&real_file, "export const v = 3;\n").expect("edit moved real.js");
  wait_until(
    || recorder.has_changed(&entry_link),
    &format!(
      "top-level file symlink notified on subsequent edit after move back, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  watch_all(&watcher, &recorder, &[], &[&entry_link], &[], &[], &[], &[]).await;
  assert_eq!(watcher.index_sizes(), (0, 0));
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn top_level_file_symlink_initially_dangling_recovers_when_target_appears() {
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let app = root.join("app");
  let ext = root.join("ext");
  let ext_sub = ext.join("sub");
  let ext_pkg = ext_sub.join("pkg");
  let real_file = ext_pkg.join("real.js");
  let entry_link = app.join("entry.js");

  fs::create_dir_all(&app).expect("create app");
  fs::create_dir_all(&ext).expect("create ext");
  symlink(&real_file, &entry_link).expect("create dangling file symlink");
  tokio::time::sleep(Duration::from_millis(300)).await;

  let watcher = new_follow_watcher();
  let recorder = EventRecorder::default();
  watch_all(&watcher, &recorder, &[&entry_link], &[], &[], &[], &[], &[]).await;
  tokio::time::sleep(Duration::from_millis(300)).await;

  fs::create_dir(&ext_sub).expect("create ext/sub");
  tokio::time::sleep(Duration::from_millis(200)).await;
  fs::create_dir(&ext_pkg).expect("create ext/sub/pkg");
  tokio::time::sleep(Duration::from_millis(200)).await;

  recorder.clear();
  fs::write(&real_file, "export const v = 1;\n").expect("create real.js");
  wait_until(
    || recorder.has_changed(&entry_link),
    &format!(
      "initially dangling top-level file symlink notified on target creation, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  recorder.clear();
  fs::write(&real_file, "export const v = 2;\n").expect("edit real.js");
  wait_until(
    || recorder.has_changed(&entry_link),
    &format!(
      "recovered top-level file symlink notified on subsequent edit, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  watch_all(&watcher, &recorder, &[], &[&entry_link], &[], &[], &[], &[]).await;
  assert_eq!(watcher.index_sizes(), (0, 0));
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn top_level_missing_symlink_initially_dangling_recovers_when_target_appears() {
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let app = root.join("app");
  let ext = root.join("ext");
  let ext_pkg = ext.join("pkg");
  let real_file = ext_pkg.join("real.js");
  let missing_link = app.join("missing.js");

  fs::create_dir_all(&app).expect("create app");
  fs::create_dir_all(&ext).expect("create ext");
  symlink(&real_file, &missing_link).expect("create dangling missing symlink");
  tokio::time::sleep(Duration::from_millis(300)).await;

  let watcher = new_follow_watcher();
  let recorder = EventRecorder::default();
  watch_all(
    &watcher,
    &recorder,
    &[],
    &[],
    &[],
    &[],
    &[&missing_link],
    &[],
  )
  .await;
  tokio::time::sleep(Duration::from_millis(300)).await;

  recorder.clear();
  fs::create_dir_all(&ext_pkg).expect("create ext/pkg");
  tokio::time::sleep(Duration::from_millis(200)).await;
  fs::write(&real_file, "export const m = 1;\n").expect("create missing target");
  wait_until(
    || recorder.has_changed(&missing_link),
    &format!(
      "initially dangling top-level missing symlink notified when target appears, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  watch_all(
    &watcher,
    &recorder,
    &[],
    &[],
    &[],
    &[],
    &[],
    &[&missing_link],
  )
  .await;
  assert_eq!(watcher.index_sizes(), (0, 0));
  watcher.close().await.expect("close watcher");
}
