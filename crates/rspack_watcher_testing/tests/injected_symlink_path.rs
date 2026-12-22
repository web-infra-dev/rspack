#![cfg(unix)]

use std::{
  fs,
  os::unix::fs::symlink,
  sync::{Arc, Mutex},
  time::{Duration, Instant, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{EventAggregateHandler, EventHandler, FsWatcher, FsWatcherOptions};

fn intern(path: impl AsRef<Path>) -> InternedPath {
  InternedPath::from(path.as_ref())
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

async fn wait_until(mut cond: impl FnMut() -> bool, msg: &str) {
  let deadline = Instant::now() + Duration::from_secs(5);
  while !cond() {
    assert!(Instant::now() < deadline, "timed out waiting for: {msg}");
    tokio::time::sleep(Duration::from_millis(20)).await;
  }
}

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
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
