#![cfg(unix)]

#[cfg(target_os = "linux")]
use std::os::unix::fs::symlink;
use std::{
  fs,
  os::unix::fs::MetadataExt,
  sync::{Arc, Mutex},
  time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
};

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

#[cfg(target_os = "linux")]
fn process_watches_inode(path: &Path) -> bool {
  let ino = fs::metadata(path).expect("stat dir").ino();
  let needle = format!("ino:{ino:x}");
  let Ok(entries) = fs::read_dir("/proc/self/fdinfo") else {
    return false;
  };
  for entry in entries.flatten() {
    let Ok(contents) = fs::read_to_string(entry.path()) else {
      continue;
    };
    if contents.lines().any(|line| {
      line.starts_with("inotify wd:") && line.split_whitespace().any(|tok| tok == needle)
    }) {
      return true;
    }
  }
  false
}

fn temp_root() -> (tempfile::TempDir, rspack_paths::Utf8PathBuf) {
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  (temp, root)
}

fn new_watcher(ignored: FsWatcherIgnored) -> FsWatcher {
  FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(30),
      ..Default::default()
    },
    ignored,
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

#[tokio::test]
async fn multi_level_missing_file_recovers_step_by_step_without_recursive_watches() {
  let (_temp, root) = temp_root();
  let src = root.join("src");
  let unrelated = src.join("unrelated_sibling/deep");
  let target = src.join("a/b/c.js");

  fs::create_dir_all(&unrelated).expect("create unrelated sibling");
  tokio::time::sleep(Duration::from_millis(200)).await;

  let watcher = new_watcher(FsWatcherIgnored::None);
  let recorder = EventRecorder::default();

  watch_all(&watcher, &recorder, &[], &[], &[], &[], &[&target], &[]).await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  #[cfg(target_os = "linux")]
  {
    assert!(
      process_watches_inode(&src),
      "nearest existing ancestor src should have a non-recursive inotify watch"
    );
    assert!(
      !process_watches_inode(&src.join("unrelated_sibling")),
      "unrelated sibling directory must not receive an inotify watch"
    );
    assert!(
      !process_watches_inode(&unrelated),
      "deep unrelated sibling directory must not receive an inotify watch"
    );
  }

  recorder.clear();
  fs::create_dir(src.join("a")).expect("create src/a");
  tokio::time::sleep(Duration::from_millis(200)).await;
  fs::create_dir(src.join("a/b")).expect("create src/a/b");
  tokio::time::sleep(Duration::from_millis(200)).await;
  fs::write(&target, "export const c = 1;\n").expect("create target file");

  wait_until(
    || recorder.has_changed(&target),
    &format!(
      "expected step-by-step multi-level missing file delivery, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn multi_level_missing_file_recovers_from_atomic_create_dir_all() {
  let (_temp, root) = temp_root();
  let src = root.join("src");
  let target = src.join("a/b/c/entry.js");

  fs::create_dir_all(&src).expect("create src");
  tokio::time::sleep(Duration::from_millis(200)).await;

  let watcher = new_watcher(FsWatcherIgnored::None);
  let recorder = EventRecorder::default();

  watch_all(&watcher, &recorder, &[], &[], &[], &[], &[&target], &[]).await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  recorder.clear();
  fs::create_dir_all(target.parent().expect("target parent")).expect("create nested dirs");
  fs::write(&target, "export const v = 1;\n").expect("create entry.js");

  wait_until(
    || recorder.has_changed(&target),
    &format!(
      "expected atomic multi-level missing file delivery, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn multi_level_missing_directory_recovers_step_by_step() {
  let (_temp, root) = temp_root();
  let src = root.join("src");
  let unrelated = src.join("unrelated_dir");
  let target_dir = src.join("a/b/ctx");

  fs::create_dir_all(&unrelated).expect("create unrelated dir");
  tokio::time::sleep(Duration::from_millis(200)).await;

  let watcher = new_watcher(FsWatcherIgnored::None);
  let recorder = EventRecorder::default();

  watch_all(&watcher, &recorder, &[], &[], &[&target_dir], &[], &[], &[]).await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  #[cfg(target_os = "linux")]
  assert!(
    !process_watches_inode(&unrelated),
    "unrelated sibling directory must not receive an inotify watch"
  );

  recorder.clear();
  fs::create_dir(src.join("a")).expect("create src/a");
  tokio::time::sleep(Duration::from_millis(200)).await;
  fs::create_dir(src.join("a/b")).expect("create src/a/b");
  tokio::time::sleep(Duration::from_millis(200)).await;
  fs::create_dir(&target_dir).expect("create target_dir");
  tokio::time::sleep(Duration::from_millis(200)).await;

  let nested_file = target_dir.join("item.js");
  fs::write(&nested_file, "export const item = 1;\n").expect("create nested file");
  wait_until(
    || recorder.has_changed(&target_dir),
    &format!(
      "expected recovered multi-level directory delivery, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn deleted_and_recreated_nested_file_subtree_recovers_without_rewatch() {
  let (_temp, root) = temp_root();
  let src = root.join("src");
  let target = src.join("a/b/entry.js");

  write_aged(&target, "export const v = 1;\n");
  tokio::time::sleep(Duration::from_millis(200)).await;

  let watcher = new_watcher(FsWatcherIgnored::None);
  let recorder = EventRecorder::default();

  watch_all(&watcher, &recorder, &[&target], &[], &[], &[], &[], &[]).await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  // Delete `entry.js` and the entire `src/a` subtree without calling `watch()` again.
  recorder.clear();
  fs::remove_file(&target).expect("remove entry.js");
  wait_until(
    || recorder.has_removed(&target),
    &format!(
      "expected removal notification when entry.js is deleted, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;
  fs::remove_dir_all(src.join("a")).expect("remove src/a");
  tokio::time::sleep(Duration::from_millis(200)).await;

  // Recreate `src/a/b/entry.js` step by step (new inodes on Linux).
  recorder.clear();
  fs::create_dir(src.join("a")).expect("recreate src/a");
  tokio::time::sleep(Duration::from_millis(200)).await;
  fs::create_dir(src.join("a/b")).expect("recreate src/a/b");
  tokio::time::sleep(Duration::from_millis(200)).await;
  fs::write(&target, "export const v = 2;\n").expect("recreate entry.js");
  wait_until(
    || recorder.has_changed(&target),
    &format!(
      "expected recovery notification after recreating src/a/b/entry.js, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  // Subsequent edit on the recreated file (new parent inode) must also deliver.
  tokio::time::sleep(Duration::from_millis(100)).await;
  recorder.clear();
  fs::write(&target, "export const v = 3;\n").expect("edit recreated entry.js");
  wait_until(
    || recorder.has_changed(&target),
    &format!(
      "expected follow-up edit delivery after recreation, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn rapid_delete_and_recreate_nested_subtree_recovers_watch() {
  let (_temp, root) = temp_root();
  let src = root.join("src");
  let dir_a = src.join("a");
  let dir_b = dir_a.join("b");
  let target = dir_b.join("entry.js");

  write_aged(&target, "export const v = 0;\n");
  tokio::time::sleep(Duration::from_millis(200)).await;

  let watcher = new_watcher(FsWatcherIgnored::None);
  let recorder = EventRecorder::default();
  watch_all(&watcher, &recorder, &[&target], &[], &[], &[], &[], &[]).await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  for round in 1..=5 {
    // Delete `src/a` and immediately recreate `src/a/b` with zero delay between steps.
    fs::remove_dir_all(&dir_a).expect("remove src/a");
    fs::create_dir(&dir_a).expect("recreate src/a");
    fs::create_dir(&dir_b).expect("recreate src/a/b");
    #[cfg(target_os = "linux")]
    wait_until(
      || process_watches_inode(&dir_b),
      &format!("round {round}: expected recreated src/a/b to be watched"),
    )
    .await;
    #[cfg(not(target_os = "linux"))]
    tokio::time::sleep(Duration::from_millis(150)).await;

    recorder.clear();
    fs::write(&target, format!("export const v = {round};\n")).expect("write entry.js");
    wait_until(
      || recorder.has_changed(&target),
      &format!(
        "round {round}: expected entry.js delivery after rapid delete+recreate, got {:?}",
        recorder.snapshot()
      ),
    )
    .await;
  }

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn moved_out_and_moved_back_intermediate_dir_with_same_inode_recovers_watch() {
  let (_temp, root) = temp_root();
  let project = root.join("project");
  let generated = project.join("generated");
  let parked = root.join("parked");
  let target = generated.join("entry.js");
  let signal = project.join("signal.js");

  fs::create_dir(&project).expect("create project");
  write_aged(&signal, "export const signal = 1;\n");
  tokio::time::sleep(Duration::from_millis(200)).await;

  let watcher = new_watcher(FsWatcherIgnored::None);
  let recorder = EventRecorder::default();

  watch_all(
    &watcher,
    &recorder,
    &[&signal],
    &[],
    &[],
    &[],
    &[&target],
    &[],
  )
  .await;
  #[cfg(target_os = "linux")]
  wait_until(
    || process_watches_inode(&project),
    "expected initial non-recursive watch on project",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  fs::create_dir(&generated).expect("create generated");
  #[cfg(target_os = "linux")]
  wait_until(
    || process_watches_inode(&generated),
    "expected intermediate directory generated to be watched",
  )
  .await;
  #[cfg(not(target_os = "linux"))]
  tokio::time::sleep(Duration::from_millis(200)).await;

  let original_inode = fs::metadata(&generated).expect("stat generated").ino();

  // Move `generated` out of the watched tree, then move the exact same inode back.
  fs::rename(&generated, &parked).expect("move generated out");
  #[cfg(target_os = "linux")]
  wait_until(
    || !process_watches_inode(&parked),
    "expected Linux inotify watch to be removed after moving generated out",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  fs::rename(&parked, &generated).expect("move generated back");
  assert_eq!(
    fs::metadata(&generated)
      .expect("stat restored generated")
      .ino(),
    original_inode,
    "moving directory back should preserve its inode"
  );
  #[cfg(target_os = "linux")]
  wait_until(
    || process_watches_inode(&generated),
    "expected generated to be re-watched after moving back with the same inode",
  )
  .await;
  #[cfg(not(target_os = "linux"))]
  tokio::time::sleep(Duration::from_millis(200)).await;

  recorder.clear();
  fs::write(&target, "export default 1;\n").expect("create generated/entry.js");
  wait_until(
    || recorder.has_changed(&target),
    &format!(
      "expected generated/entry.js delivery after moving generated back, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  recorder.clear();
  fs::write(&signal, "export const signal = 2;\n").expect("edit signal.js");
  wait_until(
    || recorder.has_changed(&signal),
    &format!(
      "expected independent signal.js change delivery, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn ignored_intermediate_dir_is_not_watched_matching_watchpack() {
  let (_temp, root) = temp_root();
  let project = root.join("project");
  let generated = project.join("generated");
  let entry = generated.join("entry.js");
  let signal = project.join("signal.js");

  fs::create_dir(&project).expect("create project");
  write_aged(&signal, "export const signal = 1;\n");
  tokio::time::sleep(Duration::from_millis(200)).await;

  let ignored = FsWatcherIgnored::Function(Arc::new(|path: String| {
    Box::pin(async move { path.ends_with("/generated") })
  }));
  let watcher = new_watcher(ignored);
  let recorder = EventRecorder::default();

  watch_all(
    &watcher,
    &recorder,
    &[&signal],
    &[],
    &[],
    &[],
    &[&entry],
    &[],
  )
  .await;
  #[cfg(target_os = "linux")]
  wait_until(
    || process_watches_inode(&project),
    "expected initial non-recursive watch on project",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  // Matching Watchpack's `DirectoryWatcher.onWatchEvent`: creating `generated`
  // is filtered by `ignored` at the parent directory, so `generated` is not
  // watched and creating `generated/entry.js` does not emit a change event.
  recorder.clear();
  fs::create_dir(&generated).expect("create ignored generated dir");
  tokio::time::sleep(Duration::from_millis(200)).await;
  #[cfg(target_os = "linux")]
  assert!(
    !process_watches_inode(&generated),
    "ignored intermediate directory must not be watched"
  );

  fs::write(&entry, "export const entry = 1;\n").expect("create generated/entry.js");
  tokio::time::sleep(Duration::from_millis(200)).await;
  assert!(
    !recorder.has_changed(&entry),
    "creating file under ignored intermediate dir should not emit, got {:?}",
    recorder.snapshot()
  );

  // Control file on the same watcher still delivers normally.
  fs::write(&signal, "export const signal = 2;\n").expect("edit signal.js");
  wait_until(
    || recorder.has_changed(&signal),
    &format!(
      "expected control signal.js delivery, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;
  assert!(
    !recorder.has_changed(&entry),
    "generated/entry.js should still not be emitted after control edit, got {:?}",
    recorder.snapshot()
  );

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn batch_create_across_ignored_intermediate_dir_skips_recovery_watches() {
  let (_temp, root) = temp_root();
  let src = root.join("src");
  let a = src.join("a");
  let generated = a.join("generated");
  let ctx = generated.join("ctx");
  let missing_entry = generated.join("sub/entry.js");
  let signal = src.join("signal.js");

  fs::create_dir(&src).expect("create src");
  write_aged(&signal, "export const signal = 1;\n");
  tokio::time::sleep(Duration::from_millis(200)).await;

  let ignored = FsWatcherIgnored::Function(Arc::new(|path: String| {
    Box::pin(async move { path.ends_with("/generated") })
  }));
  let watcher = new_watcher(ignored);
  let recorder = EventRecorder::default();

  watch_all(
    &watcher,
    &recorder,
    &[&signal],
    &[],
    &[&ctx],
    &[],
    &[&missing_entry],
    &[],
  )
  .await;
  #[cfg(target_os = "linux")]
  wait_until(
    || process_watches_inode(&src),
    "expected initial non-recursive watch on src",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  // Create the full tree in one shot so processing `Create(src/a)` sees `generated/ctx`
  // and `generated/sub` already on disk; recovery must stop above ignored `generated`.
  recorder.clear();
  fs::create_dir_all(&ctx).expect("create src/a/generated/ctx");
  fs::create_dir_all(generated.join("sub")).expect("create src/a/generated/sub");
  fs::write(ctx.join("item.js"), "export const item = 1;\n").expect("create ctx/item.js");
  fs::write(&missing_entry, "export const entry = 1;\n").expect("create sub/entry.js");
  tokio::time::sleep(Duration::from_millis(250)).await;

  #[cfg(target_os = "linux")]
  {
    assert!(
      !process_watches_inode(&generated),
      "ignored generated directory must not be watched"
    );
    assert!(
      !process_watches_inode(&ctx),
      "directory below ignored generated must not receive a recovery watch"
    );
    assert!(
      !process_watches_inode(&generated.join("sub")),
      "missing parent below ignored generated must not receive a recovery watch"
    );
  }

  fs::write(&signal, "export const signal = 2;\n").expect("edit signal.js");
  wait_until(
    || recorder.has_changed(&signal),
    &format!(
      "expected control signal.js delivery, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;
  assert!(
    !recorder.has_changed(&ctx) && !recorder.has_changed(&missing_entry),
    "batch creation across ignored dir must not notify subscribers below it, got {:?}",
    recorder.snapshot()
  );

  watcher.close().await.expect("close watcher");
}

// Linux `inotify` reports events under the symlink path passed to `watch()` even
// when `follow_symlinks = false`, whereas macOS `FSEvents` always canonicalizes
// watched paths to their physical target.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn moving_symlink_ancestor_out_and_back_preserves_missing_child_delivery() {
  let (_temp, root) = temp_root();
  let project = root.join("project");
  let real_pkg = root.join("real-package");
  let real_dist = real_pkg.join("dist");
  let linked_pkg = project.join("linked-package");
  let parked_link = root.join("parked-link");
  let target = linked_pkg.join("dist/entry.js");
  let signal = project.join("signal.js");

  fs::create_dir_all(&project).expect("create project");
  fs::create_dir_all(&real_dist).expect("create real-package/dist");
  symlink(real_pkg.as_std_path(), linked_pkg.as_std_path()).expect("create symlink");
  write_aged(&signal, "export const signal = 1;\n");
  tokio::time::sleep(Duration::from_millis(200)).await;

  let watcher = new_watcher(FsWatcherIgnored::None);
  let recorder = EventRecorder::default();

  watch_all(
    &watcher,
    &recorder,
    &[&signal],
    &[],
    &[],
    &[],
    &[&target],
    &[],
  )
  .await;
  wait_until(
    || process_watches_inode(&project) && process_watches_inode(&real_dist),
    "expected initial watches on project and real-package/dist",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  // Move ONLY the symlink out of the watched tree and move it back; real-package/dist never moves.
  fs::rename(&linked_pkg, &parked_link).expect("move symlink out");
  tokio::time::sleep(Duration::from_millis(200)).await;
  fs::rename(&parked_link, &linked_pkg).expect("move symlink back");
  wait_until(
    || process_watches_inode(&real_dist),
    "expected real-package/dist watch to remain active after symlink moves back",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  recorder.clear();
  fs::write(&target, "export default 1;\n").expect("create linked-package/dist/entry.js");
  wait_until(
    || recorder.has_changed(&target),
    &format!(
      "expected linked-package/dist/entry.js delivery after moving symlink back, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  watcher.close().await.expect("close watcher");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn creating_symlink_ancestor_recovers_missing_child_watch() {
  let (_temp, root) = temp_root();
  let project = root.join("project");
  let real_pkg = root.join("real-package");
  let real_dist = real_pkg.join("dist");
  let linked_pkg = project.join("linked-package");
  let target = linked_pkg.join("dist/entry.js");

  fs::create_dir_all(&project).expect("create project");
  fs::create_dir_all(&real_dist).expect("create real-package/dist");
  tokio::time::sleep(Duration::from_millis(200)).await;

  let watcher = new_watcher(FsWatcherIgnored::None);
  let recorder = EventRecorder::default();

  watch_all(&watcher, &recorder, &[], &[], &[], &[], &[&target], &[]).await;
  wait_until(
    || process_watches_inode(&project),
    "expected initial non-recursive watch on project",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  // Create the directory symlink after watching; its existing `dist/` subdir must gain a watch.
  symlink(real_pkg.as_std_path(), linked_pkg.as_std_path()).expect("create symlink");
  wait_until(
    || process_watches_inode(&real_dist),
    "expected real-package/dist to be watched after creating linked-package symlink",
  )
  .await;

  recorder.clear();
  fs::write(&target, "export default 1;\n").expect("create linked-package/dist/entry.js");
  wait_until(
    || recorder.has_changed(&target),
    &format!(
      "expected linked-package/dist/entry.js delivery after creating symlink, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  watcher.close().await.expect("close watcher");
}
