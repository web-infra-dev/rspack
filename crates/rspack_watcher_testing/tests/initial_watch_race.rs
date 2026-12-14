#![cfg(unix)]

#[cfg(target_os = "linux")]
use std::os::unix::fs::MetadataExt;
use std::{
  fs,
  os::unix::fs::symlink,
  sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
  },
  time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, FsWatcherOptions, testing,
};

#[derive(Clone, Default)]
struct EventRecorder {
  changed: Arc<Mutex<Vec<String>>>,
  removed: Arc<Mutex<Vec<String>>>,
  errors: Arc<Mutex<Vec<String>>>,
}

impl EventAggregateHandler for EventRecorder {
  fn on_event_handle(&self, changed: FxHashSet<String>, removed: FxHashSet<String>) {
    self.changed.lock().expect("lock changed").extend(changed);
    self.removed.lock().expect("lock removed").extend(removed);
  }

  fn on_error(&self, error: rspack_error::Error) {
    self
      .errors
      .lock()
      .expect("lock errors")
      .push(error.to_string());
  }
}

impl EventHandler for EventRecorder {}

impl EventRecorder {
  fn clear(&self) {
    self.changed.lock().expect("lock changed").clear();
    self.removed.lock().expect("lock removed").clear();
  }

  fn take_errors(&self) -> Vec<String> {
    std::mem::take(&mut *self.errors.lock().expect("lock errors"))
  }

  fn has_changed(&self, path: &Path) -> bool {
    self
      .changed
      .lock()
      .expect("lock changed")
      .iter()
      .any(|entry| Path::new(entry) == path)
  }

  #[cfg(target_os = "linux")]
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
      follow_symlinks: false,
      poll_interval: None,
      aggregate_timeout: Some(20),
    },
    ignored,
  )
}

async fn watch_paths(
  watcher: &FsWatcher,
  recorder: &EventRecorder,
  files: &[&Path],
  missing: &[&Path],
  start_time: SystemTime,
) {
  watcher
    .watch(
      (files.iter().map(intern), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (missing.iter().map(intern), std::iter::empty()),
      start_time,
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;
}

async fn unwatch_paths(
  watcher: &FsWatcher,
  recorder: &EventRecorder,
  files: &[&Path],
  missing: &[&Path],
) {
  watcher
    .watch(
      (std::iter::empty(), files.iter().map(intern)),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), missing.iter().map(intern)),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;
}

#[tokio::test]
async fn concurrent_intermediate_dir_before_initial_watch_is_watched_and_persists() {
  let (_temp, root) = temp_root();
  let project = root.join("project");
  let generated = project.join("generated");
  let nested = generated.join("nested");
  let entry = nested.join("entry.js");
  let control = project.join("control.js");

  fs::create_dir(&project).expect("create project");
  write_aged(&control, "export const control = 1;\n");
  tokio::time::sleep(Duration::from_millis(200)).await;

  let watcher = new_watcher(FsWatcherIgnored::None);
  let recorder = EventRecorder::default();

  // Simulate a generator creating `project/generated` after `analyzer.analyze`
  // picked `project` and right before `disk_watcher.watch` arms the OS watch.
  let fired = Arc::new(AtomicBool::new(false));
  let hook_fired = Arc::clone(&fired);
  let hook_generated = generated.clone();
  testing::set_before_disk_watch_hook(&watcher, move || {
    if !hook_fired.swap(true, Ordering::SeqCst) {
      fs::create_dir(&hook_generated).expect("create generated before disk_watcher.watch");
    }
  });

  watch_paths(&watcher, &recorder, &[], &[&entry], SystemTime::now()).await;
  assert!(fired.load(Ordering::SeqCst), "hook should have fired");

  #[cfg(target_os = "linux")]
  assert!(
    process_watches_inode(&generated),
    "generated/ created before initial inotify_add_watch must be watched after watch() returns"
  );

  // A follow-up watch() adding an unrelated file must keep `generated/` watched
  // rather than evicting it due to stale cached analyzer state.
  watch_paths(&watcher, &recorder, &[&control], &[], SystemTime::now()).await;
  #[cfg(target_os = "linux")]
  assert!(
    process_watches_inode(&generated),
    "generated/ must remain watched after subsequent watch() call"
  );
  tokio::time::sleep(Duration::from_millis(200)).await;

  recorder.clear();
  fs::create_dir_all(&nested).expect("create generated/nested");
  fs::write(&entry, "export default 1;\n").expect("create generated/nested/entry.js");
  wait_until(
    || recorder.has_changed(&entry),
    &format!(
      "expected generated/nested/entry.js delivery, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn concurrent_ignored_intermediate_dir_before_initial_watch_stays_unwatched() {
  let (_temp, root) = temp_root();
  let project = root.join("project");
  let generated = project.join("generated");
  let nested = generated.join("nested");
  let entry = nested.join("entry.js");
  let control = project.join("control.js");

  fs::create_dir(&project).expect("create project");
  write_aged(&control, "export const control = 1;\n");
  tokio::time::sleep(Duration::from_millis(200)).await;

  let ignored = FsWatcherIgnored::Function(Arc::new(|path: String| {
    Box::pin(async move { path.ends_with("/generated") })
  }));
  let watcher = new_watcher(ignored);
  let recorder = EventRecorder::default();

  let hook_nested = nested.clone();
  testing::set_before_disk_watch_hook(&watcher, move || {
    fs::create_dir_all(&hook_nested).expect("create ignored generated/nested before disk watch");
  });

  watch_paths(
    &watcher,
    &recorder,
    &[&control],
    &[&entry],
    SystemTime::now(),
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  #[cfg(target_os = "linux")]
  {
    assert!(
      !process_watches_inode(&generated),
      "ignored generated/ must not gain an inotify watch during initial reconciliation"
    );
    assert!(
      !process_watches_inode(&nested),
      "descendant under ignored generated/ must not gain an inotify watch"
    );
  }

  recorder.clear();
  fs::write(&entry, "export default 1;\n").expect("create entry under ignored generated/");
  tokio::time::sleep(Duration::from_millis(200)).await;
  assert!(
    !recorder.has_changed(&entry),
    "entry under ignored intermediate dir must not deliver, got {:?}",
    recorder.snapshot()
  );

  fs::write(&control, "export const control = 2;\n").expect("edit control.js");
  wait_until(
    || recorder.has_changed(&control),
    &format!(
      "expected control.js delivery, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;
  assert!(
    !recorder.has_changed(&entry),
    "entry under ignored intermediate dir must still not deliver, got {:?}",
    recorder.snapshot()
  );

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn concurrent_full_subtree_before_initial_watch_delivers_initial_and_followup_edits() {
  let (_temp, root) = temp_root();
  let project = root.join("project");
  let generated = project.join("generated");
  let nested = generated.join("nested");
  let entry = nested.join("entry.js");

  fs::create_dir(&project).expect("create project");
  tokio::time::sleep(Duration::from_millis(200)).await;

  let watcher = new_watcher(FsWatcherIgnored::None);
  let recorder = EventRecorder::default();
  let start_time = SystemTime::now();

  let hook_nested = nested.clone();
  let hook_entry = entry.clone();
  testing::set_before_disk_watch_hook(&watcher, move || {
    fs::create_dir_all(&hook_nested).expect("create generated/nested");
    fs::write(&hook_entry, "export default 1;\n").expect("create entry.js");
  });

  watch_paths(&watcher, &recorder, &[], &[&entry], start_time).await;
  #[cfg(target_os = "linux")]
  assert!(
    process_watches_inode(&nested),
    "generated/nested created before initial watch must be watched"
  );

  wait_until(
    || recorder.has_changed(&entry),
    &format!(
      "expected initial scan to deliver entry.js created during watch(), got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  tokio::time::sleep(Duration::from_millis(200)).await;
  recorder.clear();
  fs::write(&entry, "export default 2;\n").expect("edit entry.js");
  wait_until(
    || recorder.has_changed(&entry),
    &format!(
      "expected follow-up edit on entry.js to deliver, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn target_dir_vanishing_during_watch_registration_delegates_back_to_parent() {
  let (_temp, root) = temp_root();
  let src = root.join("src");
  let dir_a = src.join("a");
  let dir_b = dir_a.join("b");
  let entry = dir_b.join("entry.js");

  fs::create_dir_all(&dir_a).expect("create src/a");
  tokio::time::sleep(Duration::from_millis(200)).await;

  let watcher = new_watcher(FsWatcherIgnored::None);
  let recorder = EventRecorder::default();

  watch_paths(&watcher, &recorder, &[], &[&entry], SystemTime::now()).await;
  #[cfg(target_os = "linux")]
  wait_until(
    || process_watches_inode(&dir_a),
    "expected initial parent-delegation watch on src/a",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  // Deterministic race: the first time recovery tries to arm `src/a/b`, remove
  // `src/a/b` right before `DiskWatcher::watch_additional_one` probes/arms it.
  // The DW must fall back to delegating on `src/a` so a later recreate recovers.
  let vanished_once = Arc::new(AtomicBool::new(false));
  let hook_vanished = Arc::clone(&vanished_once);
  let hook_b = dir_b.clone();
  testing::set_before_watch_dir_hook(&watcher, move |path| {
    if path.as_path() == hook_b.as_path() && !hook_vanished.swap(true, Ordering::SeqCst) {
      let _ = fs::remove_dir(&hook_b);
    }
  });

  fs::create_dir(&dir_b).expect("create src/a/b (will vanish during arm)");
  wait_until(
    || vanished_once.load(Ordering::SeqCst),
    "expected recovery to attempt arming src/a/b and hit the vanish hook",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  #[cfg(target_os = "linux")]
  assert!(
    process_watches_inode(&dir_a),
    "src/a must stay watched after src/a/b vanished during watch registration"
  );

  recorder.clear();
  fs::create_dir(&dir_b).expect("recreate src/a/b");
  #[cfg(target_os = "linux")]
  wait_until(
    || process_watches_inode(&dir_b),
    "expected recreated src/a/b to arm its own watch",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(100)).await;

  fs::write(&entry, "export default 1;\n").expect("create src/a/b/entry.js");
  wait_until(
    || recorder.has_changed(&entry),
    &format!(
      "expected src/a/b/entry.js delivery after fallback and recreate, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  watcher.close().await.expect("close watcher");
}

// Linux `inotify` emits `IN_DELETE` + `IN_DELETE_SELF` when an ancestor of an
// isolated watched leaf directory is deleted; macOS `FSEvents` (without
// `kFSEventStreamCreateFlagWatchRoot`) drops events for a vanished root dir
// under `feature = "testing"` non-recursive watches.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn deleting_ancestor_delegates_chain_to_surviving_parent_and_unwatches_on_recovery() {
  let (_temp, root) = temp_root();
  let src = root.join("src");
  let dir_a = src.join("a");
  let dir_b = dir_a.join("b");
  let dir_c = dir_b.join("c");
  let index = dir_c.join("index.js");

  fs::create_dir_all(&dir_c).expect("create src/a/b/c");
  write_aged(&index, "export default 1;\n");
  tokio::time::sleep(Duration::from_millis(200)).await;

  let watcher = new_watcher(FsWatcherIgnored::None);
  let recorder = EventRecorder::default();

  watch_paths(&watcher, &recorder, &[&index], &[], SystemTime::now()).await;
  wait_until(
    || process_watches_inode(&dir_c),
    "expected initial watch on src/a/b/c",
  )
  .await;
  assert!(
    !process_watches_inode(&src)
      && !process_watches_inode(&dir_a)
      && !process_watches_inode(&dir_b),
    "ancestors should not be watched while src/a/b/c exists"
  );
  tokio::time::sleep(Duration::from_millis(200)).await;

  // Delete `src/a` (which removes `index.js`, `c`, `b`, `a`).
  // DW(c) -> DW(b) -> DW(a) must delegate up to surviving DW(src).
  recorder.clear();
  fs::remove_dir_all(&dir_a).expect("remove src/a");
  wait_until(
    || recorder.has_removed(&index),
    &format!(
      "expected removal of index.js, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;
  wait_until(
    || process_watches_inode(&src),
    "expected delegation chain to arm surviving ancestor src/",
  )
  .await;

  // Recreate step-by-step and verify each parent carrier releases its watch.
  fs::create_dir(&dir_a).expect("recreate src/a");
  wait_until(
    || process_watches_inode(&dir_a) && !process_watches_inode(&src),
    "expected src/a to arm and release parent carrier src/",
  )
  .await;

  fs::create_dir(&dir_b).expect("recreate src/a/b");
  wait_until(
    || process_watches_inode(&dir_b) && !process_watches_inode(&dir_a),
    "expected src/a/b to arm and release parent carrier src/a",
  )
  .await;

  fs::create_dir(&dir_c).expect("recreate src/a/b/c");
  wait_until(
    || process_watches_inode(&dir_c) && !process_watches_inode(&dir_b),
    "expected src/a/b/c to arm and release parent carrier src/a/b",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(100)).await;

  recorder.clear();
  fs::write(&index, "export default 2;\n").expect("recreate src/a/b/c/index.js");
  wait_until(
    || recorder.has_changed(&index),
    &format!(
      "expected recreated src/a/b/c/index.js delivery, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn unwatching_absent_file_cascades_parent_delegation_cleanup() {
  let (_temp, root) = temp_root();
  let src = root.join("src");
  let index = src.join("a/b/c/index.js");

  fs::create_dir(&src).expect("create src");
  tokio::time::sleep(Duration::from_millis(200)).await;

  let watcher = new_watcher(FsWatcherIgnored::None);
  let recorder = EventRecorder::default();

  watch_paths(&watcher, &recorder, &[], &[&index], SystemTime::now()).await;
  #[cfg(target_os = "linux")]
  wait_until(
    || process_watches_inode(&src),
    "expected parent-delegation watch on src/",
  )
  .await;

  unwatch_paths(&watcher, &recorder, &[], &[&index]).await;
  assert_eq!(
    testing::watcher_counts(&watcher),
    (0, (0, 0)),
    "unwatching absent file must cascade-prune entire DW parent-delegation chain"
  );
  #[cfg(target_os = "linux")]
  assert!(
    !process_watches_inode(&src),
    "unwatching absent file must release OS watch on carrier ancestor src/"
  );

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn failed_disk_watch_delegates_vanished_dir_so_subsequent_watches_recover() {
  let (_temp, root) = temp_root();
  let control = root.join("control");
  let base_js = control.join("base.js");
  let retry1 = control.join("retry1.js");
  let retry2 = control.join("retry2.js");
  let project = root.join("project");
  let generated = project.join("generated");
  let generated_entry = generated.join("entry.js");
  let parked = root.join("parked");

  write_aged(&base_js, "export const base = 1;\n");
  write_aged(&retry1, "export const retry = 1;\n");
  write_aged(&retry2, "export const retry = 2;\n");
  fs::create_dir_all(&generated).expect("create project/generated");
  tokio::time::sleep(Duration::from_millis(200)).await;

  let watcher = new_watcher(FsWatcherIgnored::None);
  let recorder = EventRecorder::default();

  watch_paths(&watcher, &recorder, &[&base_js], &[], SystemTime::now()).await;
  assert!(recorder.take_errors().is_empty());

  let moved = Arc::new(AtomicBool::new(false));
  let moved_hook = Arc::clone(&moved);
  let generated_hook = generated.clone();
  let parked_hook = parked.clone();
  testing::set_before_disk_watch_hook(&watcher, move || {
    if !moved_hook.swap(true, Ordering::SeqCst) {
      fs::rename(&generated_hook, &parked_hook).expect("move generated dir before watch");
    }
  });

  watch_paths(
    &watcher,
    &recorder,
    &[],
    &[&generated_entry],
    SystemTime::now(),
  )
  .await;
  assert!(moved.load(Ordering::SeqCst));
  assert_eq!(
    recorder.take_errors().len(),
    1,
    "expected initial failed watch to report one error"
  );

  // Subsequent unrelated watches must succeed and arm the surviving ancestor.
  watch_paths(&watcher, &recorder, &[&retry1], &[], SystemTime::now()).await;
  assert_eq!(
    recorder.take_errors(),
    Vec::<String>::new(),
    "first follow-up watch must recover without repeating vanished dir error"
  );
  #[cfg(target_os = "linux")]
  assert!(
    process_watches_inode(&project),
    "expected surviving ancestor project/ to be watched after recovery"
  );

  watch_paths(&watcher, &recorder, &[&retry2], &[], SystemTime::now()).await;
  assert_eq!(
    recorder.take_errors(),
    Vec::<String>::new(),
    "second follow-up watch must also succeed"
  );
  tokio::time::sleep(Duration::from_millis(100)).await;

  recorder.clear();
  fs::write(&retry1, "export const retry = 10;\n").expect("update retry1");
  fs::write(&retry2, "export const retry = 20;\n").expect("update retry2");
  fs::create_dir(&generated).expect("recreate project/generated");
  fs::write(&generated_entry, "export default 1;\n").expect("create generated entry");
  wait_until(
    || {
      recorder.has_changed(&retry1)
        && recorder.has_changed(&retry2)
        && recorder.has_changed(&generated_entry)
    },
    &format!(
      "expected retry1, retry2, and recreated generated/entry.js notifications, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn dangling_symlink_external_target_appearing_before_subsequent_watch_recovers() {
  let (_temp, root) = temp_root();
  let control = root.join("control");
  let base_js = control.join("base.js");
  let added_js = control.join("added.js");
  let project = root.join("project");
  let external = root.join("external-package");
  let external_dist = external.join("dist");
  let linked = project.join("linked-package");
  let linked_entry = linked.join("dist/entry.js");

  write_aged(&base_js, "export const base = 1;\n");
  write_aged(&added_js, "export const added = 1;\n");
  fs::create_dir_all(&project).expect("create project");
  symlink(&external, &linked).expect("create dangling symlink");
  tokio::time::sleep(Duration::from_millis(200)).await;

  let watcher = new_watcher(FsWatcherIgnored::None);
  let recorder = EventRecorder::default();

  watch_paths(
    &watcher,
    &recorder,
    &[&base_js],
    &[&linked_entry],
    SystemTime::now(),
  )
  .await;
  assert_eq!(
    testing::watcher_counts(&watcher).0,
    4,
    "expected control, project, linked-package, and linked-package/dist DWs while dangling"
  );
  #[cfg(target_os = "linux")]
  assert!(
    process_watches_inode(&project),
    "expected dangling symlink chain to delegate to project/"
  );

  // Materialize external target outside watched tree; symlink itself never changes.
  fs::create_dir_all(&external_dist).expect("create external-package/dist");
  tokio::time::sleep(Duration::from_millis(100)).await;

  watch_paths(&watcher, &recorder, &[&added_js], &[], SystemTime::now()).await;
  assert_eq!(recorder.take_errors(), Vec::<String>::new());
  assert_eq!(
    testing::watcher_counts(&watcher).0,
    2,
    "expected subsequent watch() to arm linked-package/dist and prune carrier DWs"
  );
  #[cfg(target_os = "linux")]
  {
    assert!(
      process_watches_inode(&external_dist),
      "expected subsequent watch() to arm newly materialized external-package/dist"
    );
    assert!(
      !process_watches_inode(&project),
      "expected temporary carrier watch on project/ to be released"
    );
  }
  tokio::time::sleep(Duration::from_millis(200)).await;

  recorder.clear();
  fs::write(&added_js, "export const added = 2;\n").expect("update added.js");
  wait_until(
    || recorder.has_changed(&added_js),
    &format!(
      "expected added.js notification, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  fs::write(external_dist.join("entry.js"), "export default 1;\n").expect("create entry.js");
  #[cfg(target_os = "linux")]
  wait_until(
    || recorder.has_changed(&linked_entry),
    &format!(
      "expected linked-package/dist/entry.js notification, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  watcher.close().await.expect("close watcher");
}
