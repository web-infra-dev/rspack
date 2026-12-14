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
  errors: Arc<Mutex<Vec<String>>>,
}

impl EventAggregateHandler for EventRecorder {
  fn on_event_handle(&self, changed: FxHashSet<String>, _removed: FxHashSet<String>) {
    self.changed.lock().expect("lock changed").extend(changed);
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

  fn snapshot(&self) -> Vec<String> {
    self.changed.lock().expect("lock changed").clone()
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

fn new_watcher() -> FsWatcher {
  FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: false,
      poll_interval: None,
      aggregate_timeout: Some(20),
    },
    FsWatcherIgnored::None,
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

#[tokio::test]
async fn failed_disk_watch_dir_restored_before_retry_rearms_on_next_watch() {
  let (_temp, root) = temp_root();
  let control = root.join("control");
  let base_js = control.join("base.js");
  let retry_js = control.join("retry.js");
  let project = root.join("project");
  let generated = project.join("generated");
  let optional = generated.join("optional.js");
  let parked = root.join("parked");

  write_aged(&base_js, "export const base = 1;\n");
  write_aged(&retry_js, "export const retry = 1;\n");
  fs::create_dir_all(&generated).expect("create project/generated");
  tokio::time::sleep(Duration::from_millis(200)).await;

  let watcher = new_watcher();
  let recorder = EventRecorder::default();

  watch_paths(&watcher, &recorder, &[&base_js], &[], SystemTime::now()).await;
  assert!(recorder.take_errors().is_empty());

  let moved = Arc::new(AtomicBool::new(false));
  let moved_hook = Arc::clone(&moved);
  let generated_hook = generated.clone();
  let parked_hook = parked.clone();
  testing::set_before_disk_watch_hook(&watcher, move || {
    if !moved_hook.swap(true, Ordering::SeqCst) {
      fs::rename(&generated_hook, &parked_hook).expect("move generated before watch");
    }
  });

  watch_paths(&watcher, &recorder, &[], &[&optional], SystemTime::now()).await;
  assert!(moved.load(Ordering::SeqCst));
  assert_eq!(recorder.take_errors().len(), 1);

  // Restore generated/ BEFORE the next watch() call while project/ is still unwatched.
  fs::rename(&parked, &generated).expect("restore generated before retry");

  watch_paths(&watcher, &recorder, &[&retry_js], &[], SystemTime::now()).await;
  assert_eq!(recorder.take_errors(), Vec::<String>::new());
  assert_eq!(
    testing::watcher_counts(&watcher).0,
    2,
    "expected retry watch() to reconcile project/ carrier and re-arm generated/"
  );
  #[cfg(target_os = "linux")]
  {
    assert!(
      process_watches_inode(&generated),
      "expected restored generated/ to be watched after retry"
    );
    assert!(
      !process_watches_inode(&project),
      "expected temporary carrier watch on project/ to be released"
    );
  }
  tokio::time::sleep(Duration::from_millis(200)).await;

  recorder.clear();
  fs::write(&retry_js, "export const retry = 2;\n").expect("update retry.js");
  fs::write(&optional, "export default 1;\n").expect("create optional.js");
  wait_until(
    || recorder.has_changed(&retry_js) && recorder.has_changed(&optional),
    &format!(
      "expected retry.js and optional.js notifications, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn dangling_symlink_created_after_subscription_recovers_on_subsequent_watch() {
  let (_temp, root) = temp_root();
  let control = root.join("control");
  let signal = control.join("signal.js");
  let added = control.join("added.js");
  let project = root.join("project");
  let linked = project.join("linked-package");
  let external = root.join("external-package");
  let external_dist = external.join("dist");
  let target = linked.join("dist/entry.js");

  write_aged(&signal, "old");
  write_aged(&added, "old");
  fs::create_dir_all(&project).expect("create project");
  tokio::time::sleep(Duration::from_millis(200)).await;

  let watcher = new_watcher();
  let recorder = EventRecorder::default();

  // Subscribe BEFORE linked-package exists at all (not even as a symlink).
  watch_paths(
    &watcher,
    &recorder,
    &[&signal],
    &[&target],
    SystemTime::now(),
  )
  .await;
  assert_eq!(testing::watcher_counts(&watcher).0, 4);
  #[cfg(target_os = "linux")]
  assert!(process_watches_inode(&project));

  // Create the dangling symlink after subscription.
  symlink(&external, &linked).expect("create dangling symlink");
  recorder.clear();
  fs::write(&signal, "after link").expect("signal after symlink");
  wait_until(
    || recorder.has_changed(&signal),
    &format!("expected signal after link, got {:?}", recorder.snapshot()),
  )
  .await;

  // Materialize external target outside watched coverage, then run an unrelated watch().
  fs::create_dir_all(&external_dist).expect("create external-package/dist");
  tokio::time::sleep(Duration::from_millis(100)).await;

  watch_paths(&watcher, &recorder, &[&added], &[], SystemTime::now()).await;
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
  fs::write(&added, "updated").expect("update added.js");
  wait_until(
    || recorder.has_changed(&added),
    &format!(
      "expected added.js notification, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  fs::write(external_dist.join("entry.js"), "export default 1;\n").expect("create entry.js");
  #[cfg(target_os = "linux")]
  wait_until(
    || recorder.has_changed(&target),
    &format!(
      "expected linked-package/dist/entry.js notification, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn retargeting_unwatched_symlink_to_target_without_subdir_delegates_on_next_watch() {
  let (_temp, root) = temp_root();
  let control = root.join("control");
  let base_js = control.join("base.js");
  let added_js = control.join("added.js");
  let project = root.join("project");
  let target_a = root.join("target-a");
  let target_a_dist = target_a.join("dist");
  let target_b = root.join("target-b");
  let target_b_dist = target_b.join("dist");
  let linked = project.join("linked-package");
  let staging = project.join("linked-package.next");
  let linked_entry = linked.join("dist/entry.js");

  write_aged(&base_js, "export const base = 1;\n");
  write_aged(&added_js, "export const added = 1;\n");
  fs::create_dir_all(&project).expect("create project");
  fs::create_dir_all(&target_a_dist).expect("create target-a/dist");
  fs::create_dir_all(&target_b).expect("create target-b");
  symlink(&target_a, &linked).expect("create initial symlink to target-a");
  tokio::time::sleep(Duration::from_millis(200)).await;

  let watcher = new_watcher();
  let recorder = EventRecorder::default();

  watch_paths(
    &watcher,
    &recorder,
    &[&base_js],
    &[&linked_entry],
    SystemTime::now(),
  )
  .await;
  assert_eq!(testing::watcher_counts(&watcher).0, 2);
  #[cfg(target_os = "linux")]
  {
    assert!(process_watches_inode(&target_a_dist));
    assert!(!process_watches_inode(&project));
  }

  // Retarget unwatched symlink to target-b (where dist/ does not exist yet).
  symlink(&target_b, &staging).expect("create staging symlink");
  fs::rename(&staging, &linked).expect("atomically retarget symlink");
  tokio::time::sleep(Duration::from_millis(100)).await;

  watch_paths(&watcher, &recorder, &[&added_js], &[], SystemTime::now()).await;
  assert_eq!(recorder.take_errors(), Vec::<String>::new());
  assert_eq!(
    testing::watcher_counts(&watcher).0,
    3,
    "expected vanished linked-package/dist to delegate to existing linked-package (target-b)"
  );
  #[cfg(target_os = "linux")]
  {
    assert!(
      process_watches_inode(&target_b),
      "expected watch to move onto target-b carrier"
    );
    assert!(
      !process_watches_inode(&target_a_dist),
      "expected stale target-a/dist watch to be released"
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

  fs::create_dir_all(&target_b_dist).expect("create target-b/dist");
  fs::write(target_b_dist.join("entry.js"), "export default 2;\n").expect("create entry.js");
  #[cfg(target_os = "linux")]
  wait_until(
    || recorder.has_changed(&linked_entry),
    &format!(
      "expected target-b/dist/entry.js notification via linked-package, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  watcher.close().await.expect("close watcher");
}
