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
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherOptions, TimeInfoEntry,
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
  let to_iter = |paths: &[&Path]| paths.iter().map(intern).collect::<Vec<_>>().into_iter();
  watcher
    .watch(
      (to_iter(files_added), to_iter(files_removed)),
      (to_iter(dirs_added), to_iter(dirs_removed)),
      (to_iter(missing_added), to_iter(missing_removed)),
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

fn has_file_entry(watcher: &FsWatcher, file: &Path) -> bool {
  let (file_timestamps, _) = watcher.collect_time_info_entries();
  file_timestamps
    .into_iter()
    .any(|(name, entry)| Path::new(&name) == file && matches!(entry, TimeInfoEntry::Entry { .. }))
}

#[tokio::test]
async fn top_level_file_symlink_retarget_rebinds_and_stops_watching_old_target() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let src = root.join("src");
  let entry = src.join("entry.js");
  let staged = src.join(".entry-next");
  let v1 = root.join("pkg-v1/index.js");
  let v2 = root.join("pkg-v2/index.js");

  fs::create_dir_all(&src).expect("create src");
  write_aged(&v1, "export const v = 'v1';\n");
  write_aged(&v2, "export const v = 'v2';\n");
  symlink(&v1, &entry).expect("symlink entry -> v1");
  tokio::time::sleep(Duration::from_millis(300)).await;

  let watcher = new_follow_watcher();
  let recorder = EventRecorder::default();
  watch_all(&watcher, &recorder, &[&entry], &[], &[], &[], &[], &[]).await;
  tokio::time::sleep(Duration::from_millis(300)).await;

  recorder.clear();
  fs::write(&v1, "export const v = 'v1-edit';\n").expect("edit v1");
  wait_until(|| recorder.has_changed(&entry), "entry notified on v1 edit").await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  // Retarget top-level file symlink without calling watch() again.
  recorder.clear();
  symlink(&v2, &staged).expect("stage v2 symlink");
  fs::rename(&staged, &entry).expect("retarget entry -> v2");
  wait_until(
    || recorder.has_changed(&entry),
    "entry notified on retarget to v2",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  // Editing the new target notifies logical entry.
  recorder.clear();
  fs::write(&v2, "export const v = 'v2-edit';\n").expect("edit v2");
  wait_until(
    || recorder.has_changed(&entry),
    "entry notified on new target v2 edit",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  // Editing the old target no longer notifies entry.
  recorder.clear();
  fs::write(&v1, "export const v = 'v1-stale';\n").expect("edit stale v1");
  tokio::time::sleep(Duration::from_millis(300)).await;
  assert!(
    !recorder.has_changed(&entry),
    "stale target v1 must no longer notify entry: {:?}",
    recorder.snapshot()
  );

  watch_all(&watcher, &recorder, &[], &[&entry], &[], &[], &[], &[]).await;
  assert_eq!(watcher.index_sizes(), (0, 0));
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn top_level_file_through_directory_symlink_retarget_rebinds_target() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let src = root.join("src");
  let pkg_link = src.join("pkg");
  let staged = src.join(".pkg-next");
  let logical_file = pkg_link.join("index.js");
  let v1_dir = root.join("pkg-v1");
  let v2_dir = root.join("pkg-v2");
  let v1_file = v1_dir.join("index.js");
  let v2_file = v2_dir.join("index.js");

  fs::create_dir_all(&src).expect("create src");
  write_aged(&v1_file, "export const v = 1;\n");
  write_aged(&v2_file, "export const v = 2;\n");
  symlink(&v1_dir, &pkg_link).expect("symlink pkg -> pkg-v1");
  tokio::time::sleep(Duration::from_millis(300)).await;

  let watcher = new_follow_watcher();
  let recorder = EventRecorder::default();
  watch_all(
    &watcher,
    &recorder,
    &[&logical_file],
    &[],
    &[],
    &[],
    &[],
    &[],
  )
  .await;
  tokio::time::sleep(Duration::from_millis(300)).await;

  recorder.clear();
  symlink(&v2_dir, &staged).expect("stage pkg -> pkg-v2");
  fs::rename(&staged, &pkg_link).expect("retarget pkg -> pkg-v2");
  wait_until(
    || recorder.has_changed(&logical_file),
    "logical_file notified when intermediate dir symlink retargets",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  recorder.clear();
  fs::write(&v2_file, "export const v = 3;\n").expect("edit v2_file");
  wait_until(
    || recorder.has_changed(&logical_file),
    "logical_file notified on new target v2_file edit",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  recorder.clear();
  fs::write(&v1_file, "export const v = 99;\n").expect("edit stale v1_file");
  tokio::time::sleep(Duration::from_millis(300)).await;
  assert!(
    !recorder.has_changed(&logical_file),
    "old target v1_file must no longer notify logical_file: {:?}",
    recorder.snapshot()
  );

  watch_all(
    &watcher,
    &recorder,
    &[],
    &[&logical_file],
    &[],
    &[],
    &[],
    &[],
  )
  .await;
  assert_eq!(watcher.index_sizes(), (0, 0));
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn top_level_directory_symlink_retarget_rebinds_and_rescans_new_target() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let src = root.join("src");
  let pkg_link = src.join("pkg");
  let staged = src.join(".pkg-next");
  let v1_dir = root.join("pkg-v1");
  let v2_dir = root.join("pkg-v2");
  let v1_deep = v1_dir.join("sub/a.js");
  let v2_deep = v2_dir.join("sub/b.js");

  fs::create_dir_all(&src).expect("create src");
  write_aged(&v1_deep, "export const a = 1;\n");
  write_aged(&v2_deep, "export const b = 1;\n");
  symlink(&v1_dir, &pkg_link).expect("symlink pkg -> pkg-v1");
  tokio::time::sleep(Duration::from_millis(300)).await;

  let watcher = new_follow_watcher();
  let recorder = EventRecorder::default();
  watch_all(&watcher, &recorder, &[], &[], &[&pkg_link], &[], &[], &[]).await;
  assert!(has_file_entry(&watcher, &v1_deep));
  tokio::time::sleep(Duration::from_millis(300)).await;

  recorder.clear();
  fs::write(&v1_deep, "export const a = 2;\n").expect("edit v1_deep");
  wait_until(
    || recorder.has_changed(&pkg_link),
    "pkg_link notified on v1_deep edit",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  // Retarget top-level watched directory symlink from pkg-v1 to pkg-v2.
  recorder.clear();
  symlink(&v2_dir, &staged).expect("stage pkg -> pkg-v2");
  fs::rename(&staged, &pkg_link).expect("retarget pkg -> pkg-v2");
  wait_until(
    || {
      recorder.has_changed(&pkg_link)
        && has_file_entry(&watcher, &v2_deep)
        && !has_file_entry(&watcher, &v1_deep)
    },
    "pkg_link rebound and rescanned to pkg-v2",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  // Editing deep file in new target notifies pkg_link.
  recorder.clear();
  fs::write(&v2_deep, "export const b = 2;\n").expect("edit v2_deep");
  wait_until(
    || recorder.has_changed(&pkg_link),
    "pkg_link notified on new target v2_deep edit",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  // Editing deep file in old target no longer notifies pkg_link.
  recorder.clear();
  fs::write(&v1_deep, "export const a = 3;\n").expect("edit stale v1_deep");
  tokio::time::sleep(Duration::from_millis(300)).await;
  assert!(
    !recorder.has_changed(&pkg_link),
    "stale target v1_deep must no longer notify pkg_link: {:?}",
    recorder.snapshot()
  );

  watch_all(&watcher, &recorder, &[], &[], &[], &[&pkg_link], &[], &[]).await;
  assert_eq!(watcher.index_sizes(), (0, 0));
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn top_level_direct_file_replaced_by_symlink_and_back_to_regular_file() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let src = root.join("src");
  let entry = src.join("entry.js");
  let staged = src.join(".entry-link");
  let outside = root.join("outside/real.js");

  write_aged(&entry, "export const v = 'direct';\n");
  write_aged(&outside, "export const v = 'real-1';\n");
  tokio::time::sleep(Duration::from_millis(300)).await;

  let watcher = new_follow_watcher();
  let recorder = EventRecorder::default();
  watch_all(&watcher, &recorder, &[&entry], &[], &[], &[], &[], &[]).await;
  tokio::time::sleep(Duration::from_millis(300)).await;

  // Replace regular file with symlink -> outside/real.js.
  recorder.clear();
  symlink(&outside, &staged).expect("stage symlink");
  fs::rename(&staged, &entry).expect("replace regular file with symlink");
  wait_until(
    || recorder.has_changed(&entry),
    "entry notified when replaced by symlink",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  // Editing external target notifies entry.
  recorder.clear();
  fs::write(&outside, "export const v = 'real-2';\n").expect("edit outside");
  wait_until(
    || recorder.has_changed(&entry),
    "entry notified on external symlink target edit",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  // Replace symlink back with a regular file.
  recorder.clear();
  fs::remove_file(&entry).expect("unlink symlink");
  fs::write(&entry, "export const v = 'regular-again';\n").expect("write regular file");
  wait_until(
    || recorder.has_changed(&entry),
    "entry notified when replaced back with regular file",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  // Editing old external target must no longer notify entry.
  recorder.clear();
  fs::write(&outside, "export const v = 'real-stale';\n").expect("edit stale outside");
  tokio::time::sleep(Duration::from_millis(300)).await;
  assert!(
    !recorder.has_changed(&entry),
    "old external target must no longer notify regular entry: {:?}",
    recorder.snapshot()
  );

  // Editing regular entry still notifies entry.
  recorder.clear();
  fs::write(&entry, "export const v = 'regular-2';\n").expect("edit regular entry");
  wait_until(
    || recorder.has_changed(&entry),
    "regular entry still notified after reverting from symlink",
  )
  .await;

  watch_all(&watcher, &recorder, &[], &[&entry], &[], &[], &[], &[]).await;
  assert_eq!(watcher.index_sizes(), (0, 0));
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn top_level_missing_under_absent_dir_appearing_as_symlink_notifies_and_tracks_target() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let src = root.join("src");
  let pkg_link = src.join("pkg");
  let missing_dep = pkg_link.join("sub/target.js");
  let outside = root.join("outside");
  let real_target = outside.join("sub/target.js");

  fs::create_dir_all(&src).expect("create src");
  write_aged(&real_target, "export const t = 1;\n");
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
    &[&missing_dep],
    &[],
  )
  .await;
  tokio::time::sleep(Duration::from_millis(300)).await;

  // Creating `src/pkg -> outside` makes aged `outside/sub/target.js` appear at `missing_dep`.
  recorder.clear();
  symlink(&outside, &pkg_link).expect("symlink pkg -> outside");
  wait_until(
    || recorder.has_changed(&missing_dep),
    "missing_dep notified when absent ancestor appears as symlink to existing target",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  // Subsequent edits to `outside/sub/target.js` continue notifying `missing_dep`.
  recorder.clear();
  fs::write(&real_target, "export const t = 2;\n").expect("edit real_target");
  wait_until(
    || recorder.has_changed(&missing_dep),
    "missing_dep notified on subsequent edit to resolved target",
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
    &[&missing_dep],
  )
  .await;
  assert_eq!(watcher.index_sizes(), (0, 0));
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn trigger_event_with_logical_path_under_directory_symlink_notifies_virtual_file() {
  #[derive(Clone, Default)]
  struct InvalidationRecorder(Arc<Mutex<Vec<String>>>);

  impl EventAggregateHandler for InvalidationRecorder {
    fn on_event_handle(&self, changed: FxHashSet<String>, removed: FxHashSet<String>) {
      let mut entries = self.0.lock().expect("lock recorder");
      entries.extend(changed);
      entries.extend(removed);
    }
  }

  impl EventHandler for InvalidationRecorder {}

  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let package_dir = root.join("package");
  let linked_dir = root.join("linked-package");
  fs::create_dir_all(&package_dir).expect("create package dir");
  symlink(&package_dir, &linked_dir).expect("symlink linked-package -> package");

  let logical_virtual = linked_dir.join("virtual.js");
  let physical_virtual = package_dir.join("virtual.js");

  let watcher = new_follow_watcher();
  let recorder = InvalidationRecorder::default();
  watcher
    .watch(
      (
        std::iter::once(intern(&logical_virtual)),
        std::iter::empty(),
      ),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;
  tokio::time::sleep(Duration::from_millis(300)).await;

  let has_logical = |rec: &InvalidationRecorder| {
    rec
      .0
      .lock()
      .expect("lock recorder")
      .iter()
      .any(|entry| Path::new(entry) == logical_virtual.as_path())
  };

  recorder.0.lock().expect("lock recorder").clear();
  watcher.trigger_event(
    &intern(&logical_virtual),
    rspack_watcher::FsEventKind::Change,
  );
  wait_until(
    || has_logical(&recorder),
    "logical trigger_event notifies virtual file under directory symlink",
  )
  .await;

  tokio::time::sleep(Duration::from_millis(150)).await;
  recorder.0.lock().expect("lock recorder").clear();
  watcher.trigger_event(
    &intern(&physical_virtual),
    rspack_watcher::FsEventKind::Change,
  );
  wait_until(
    || has_logical(&recorder),
    "physical trigger_event still notifies virtual file logical key",
  )
  .await;

  watcher
    .watch(
      (
        std::iter::empty(),
        std::iter::once(intern(&logical_virtual)),
      ),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder),
    )
    .await;
  assert_eq!(watcher.index_sizes(), (0, 0));
  watcher.close().await.expect("close watcher");
}
