use std::{
  fs,
  sync::{Arc, Mutex},
  time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{EventAggregateHandler, EventHandler, FsWatcher, FsWatcherOptions};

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
  use std::os::unix::fs::MetadataExt;
  let ino = fs::metadata(path).expect("stat watched dir").ino();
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
async fn downgrading_parent_recursive_watch_preserves_child_file_delivery() {
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let src = root.join("src");
  let keep = src.join("keep.txt");
  let entry = src.join("sub/entry.txt");
  let unresolved = src.join("unresolved/module.js");

  write_aged(&keep, "keep");
  write_aged(&entry, "OLD");
  tokio::time::sleep(Duration::from_millis(200)).await;

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(30),
      ..Default::default()
    },
    Default::default(),
  );
  let recorder = EventRecorder::default();

  // `unresolved` is 2 levels below `src`, upgrading `src` to Recursive on Linux
  // while `src/sub` is explicitly watched for `entry`.
  watch_all(
    &watcher,
    &recorder,
    &[&keep, &entry],
    &[],
    &[],
    &[],
    &[&unresolved],
    &[],
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  // Withdraw only the missing dependency so `src` downgrades to NonRecursive.
  watch_all(&watcher, &recorder, &[], &[], &[], &[], &[], &[&unresolved]).await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  #[cfg(target_os = "linux")]
  {
    assert!(
      process_watches_inode(&src.join("sub")),
      "explicit child directory should remain watched on Linux after parent downgrade"
    );
    let fresh_after_downgrade = src.join("fresh_after_downgrade");
    fs::create_dir(&fresh_after_downgrade).expect("create dir after downgrade");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
      !process_watches_inode(&fresh_after_downgrade),
      "downgraded NonRecursive parent must not auto-watch newly created subdirectories"
    );
  }

  recorder.clear();
  fs::write(&entry, "NEW").expect("edit child entry");
  wait_until(
    || recorder.has_changed(&entry),
    &format!(
      "expected child entry delivery after parent downgrade, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  #[cfg(target_os = "linux")]
  {
    // Re-upgrading back to Recursive must resume auto-watching newly created subdirectories.
    let later_unresolved = src.join("later/deep.js");
    watch_all(
      &watcher,
      &recorder,
      &[],
      &[],
      &[],
      &[],
      &[&later_unresolved],
      &[],
    )
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let fresh_after_reupgrade = src.join("fresh_after_reupgrade");
    fs::create_dir(&fresh_after_reupgrade).expect("create dir after re-upgrade");
    wait_until(
      || process_watches_inode(&fresh_after_reupgrade),
      "re-upgraded Recursive parent should auto-watch newly created subdirectories",
    )
    .await;
  }

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn downgrading_nested_recursive_watch_preserves_retained_ancestor_coverage() {
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let src = root.join("src");
  let sub_index = src.join("sub/index.js");
  let deep_a = src.join("sub/deep/a.js");
  let deep_b = src.join("sub/deep/b.js");
  let src_missing = src.join("absent/entry.js");
  let sub_missing = src.join("sub/absent/entry.js");

  write_aged(&sub_index, "export const i = 1;\n");
  write_aged(&deep_a, "export const a = 1;\n");
  write_aged(&deep_b, "export const b = 1;\n");
  tokio::time::sleep(Duration::from_millis(200)).await;

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(30),
      ..Default::default()
    },
    Default::default(),
  );
  let recorder = EventRecorder::default();

  watch_all(
    &watcher,
    &recorder,
    &[&sub_index],
    &[],
    &[&src],
    &[],
    &[&src_missing, &sub_missing],
    &[],
  )
  .await;
  tokio::time::sleep(Duration::from_millis(250)).await;

  recorder.clear();
  fs::write(&deep_a, "export const a = 2;\n").expect("edit deep_a");
  wait_until(
    || recorder.has_changed(&src),
    "initial deep edit under src context should notify src",
  )
  .await;

  // Downgrade only `src/sub` while `src` retains its recursive coverage.
  watch_all(
    &watcher,
    &recorder,
    &[],
    &[],
    &[],
    &[],
    &[],
    &[&sub_missing],
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  recorder.clear();
  fs::write(&deep_b, "export const b = 2;\n").expect("edit deep_b");
  wait_until(
    || recorder.has_changed(&src),
    &format!(
      "expected deep_b edit under retained src context after sub downgrade, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  // A brand-new subdirectory created under downgraded `src/sub` must still be
  // auto-watched for the surviving recursive ancestor `src`, and subsequent
  // file edits inside it must notify `src`.
  recorder.clear();
  let new_dir = src.join("sub/new");
  fs::create_dir(&new_dir).expect("create src/sub/new");
  #[cfg(target_os = "linux")]
  wait_until(
    || process_watches_inode(&new_dir),
    "newly created src/sub/new should be auto-watched under retained recursive ancestor src",
  )
  .await;
  wait_until(
    || recorder.has_changed(&src),
    "creating src/sub/new should notify retained src context",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(100)).await;

  recorder.clear();
  let new_file = new_dir.join("fresh.js");
  fs::write(&new_file, "export const fresh = 1;\n").expect("create fresh.js");
  wait_until(
    || recorder.has_changed(&src),
    &format!(
      "creating src/sub/new/fresh.js should notify retained src context, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;
  tokio::time::sleep(Duration::from_millis(100)).await;

  recorder.clear();
  fs::write(&new_file, "export const fresh = 2;\n").expect("modify fresh.js");
  wait_until(
    || recorder.has_changed(&src),
    &format!(
      "modifying src/sub/new/fresh.js should notify retained src context, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  watcher.close().await.expect("close watcher");
}

#[cfg(unix)]
#[tokio::test]
async fn retargeting_shared_symlink_preserves_target_dir_delivery() {
  use std::os::unix::fs::symlink;

  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let dir_a = root.join("a");
  let dir_b = root.join("b");
  let link = root.join("link");
  let tmp_link = root.join("link_tmp");
  let link_index = link.join("index.js");
  let keep = dir_a.join("keep.js");

  write_aged(&dir_a.join("index.js"), "export const v = 'a';\n");
  write_aged(&keep, "export const keep = 1;\n");
  write_aged(&dir_b.join("index.js"), "export const v = 'b';\n");
  symlink(&dir_a, &link).expect("create initial symlink");
  tokio::time::sleep(Duration::from_millis(200)).await;

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(30),
      ..Default::default()
    },
    Default::default(),
  );
  let recorder = EventRecorder::default();

  // Watch both `link/index.js` (symlink -> `a`) and `a/keep.js` directly.
  // On Linux, `inotify_add_watch` assigns the same kernel watch descriptor to
  // both `link` and `a`.
  watch_all(
    &watcher,
    &recorder,
    &[&link_index, &keep],
    &[],
    &[],
    &[],
    &[],
    &[],
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  // Atomically retarget `link -> b` while keeping both subscriptions, then
  // trigger a watch update so `DiskWatcher::watch` sees `link`'s stale inode.
  symlink(&dir_b, &tmp_link).expect("create replacement symlink");
  fs::rename(&tmp_link, &link).expect("atomically retarget symlink");

  let extra = root.join("extra.js");
  write_aged(&extra, "export const extra = 1;\n");
  watch_all(&watcher, &recorder, &[&extra], &[], &[], &[], &[], &[]).await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  recorder.clear();
  fs::write(&keep, "export const keep = 2;\n").expect("edit a/keep.js");
  wait_until(
    || recorder.has_changed(&keep),
    &format!(
      "expected a/keep.js delivery after retargeting shared symlink link -> b, got {:?}",
      recorder.snapshot()
    ),
  )
  .await;

  watcher.close().await.expect("close watcher");
}
