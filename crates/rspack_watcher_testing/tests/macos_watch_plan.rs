#![cfg(target_os = "macos")]

use std::{
  fs,
  sync::{Arc, Mutex},
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, FsWatcherOptions, TimeInfoEntry,
};
use tokio::sync::mpsc;

#[derive(Clone)]
struct Recorder {
  changed: Arc<Mutex<Vec<String>>>,
  errors: Arc<Mutex<Vec<String>>>,
  tx: mpsc::UnboundedSender<()>,
}

impl EventAggregateHandler for Recorder {
  fn on_event_handle(&self, changed: FxHashSet<String>, _deleted: FxHashSet<String>) {
    self.changed.lock().expect("lock changed").extend(changed);
    let _ = self.tx.send(());
  }

  fn on_error(&self, error: rspack_error::Error) {
    self
      .errors
      .lock()
      .expect("lock errors")
      .push(error.to_string());
  }
}

impl EventHandler for Recorder {}

#[tokio::test]
async fn macos_fs_watcher_folds_many_parents_without_errors() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let mut dirs = Vec::new();
  for p in 0..15 {
    for c in 0..2 {
      let dir = root.join(format!("pkg_{p:02}")).join(format!("sub_{c}"));
      fs::create_dir_all(&dir).expect("create dir");
      let file = dir.join("index.js");
      fs::write(&file, "v0").expect("write file");
      let past = SystemTime::now() - Duration::from_secs(5);
      fs::OpenOptions::new()
        .write(true)
        .open(&file)
        .expect("open file")
        .set_modified(past)
        .expect("set mtime");
      dirs.push(dir);
    }
  }

  let (tx, mut rx) = mpsc::unbounded_channel();
  let recorder = Recorder {
    changed: Arc::new(Mutex::new(Vec::new())),
    errors: Arc::new(Mutex::new(Vec::new())),
    tx,
  };
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(50),
      ..Default::default()
    },
    FsWatcherIgnored::None,
  );
  let dir_interned: Vec<InternedPath> = dirs.iter().map(InternedPath::from).collect();
  watcher
    .watch(
      (Vec::new().into_iter(), Vec::new().into_iter()),
      (dir_interned.into_iter(), Vec::new().into_iter()),
      (Vec::new().into_iter(), Vec::new().into_iter()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  assert!(
    recorder.errors.lock().expect("lock errors").is_empty(),
    "unexpected watcher errors: {:?}",
    recorder.errors.lock().expect("lock errors")
  );

  tokio::time::sleep(Duration::from_millis(80)).await;
  recorder.changed.lock().expect("lock changed").clear();
  let target_dir = &dirs[23];
  fs::write(target_dir.join("index.js"), "v1").expect("edit file");

  let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  loop {
    let seen = recorder
      .changed
      .lock()
      .expect("lock changed")
      .iter()
      .any(|item| Path::new(item) == target_dir.as_path());
    if seen {
      break;
    }
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    assert!(
      !remaining.is_zero(),
      "timed out waiting for edit in {target_dir}"
    );
    let _ = tokio::time::timeout(remaining, rx.recv()).await;
  }

  assert!(
    recorder.errors.lock().expect("lock errors").is_empty(),
    "unexpected watcher errors after edit: {:?}",
    recorder.errors.lock().expect("lock errors")
  );
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn macos_folded_symlink_dirs_keep_logical_parent_watch_for_unlink() {
  // End-to-end regression for #265: under `follow_symlinks: true`, watching >20
  // symlinked directories under `workspace/links/pkg_XX -> store/pkg_XX` folds
  // canonical targets under `store` into a single `Recursive` root, while the
  // graph engine's symlink hop watching keeps `workspace/links` watched so
  // unlinking a symlink (while the canonical target remains) still emits remove
  // events and nulls its snapshot entry.
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let store = root.join("store");
  let links = root.join("workspace").join("links");
  fs::create_dir_all(&store).expect("create store");
  fs::create_dir_all(&links).expect("create links");

  let past = SystemTime::now() - Duration::from_secs(60);
  let mut link_dirs = Vec::new();
  let mut link_files = Vec::new();
  for i in 0..24 {
    let real_pkg = store.join(format!("pkg_{i:02}"));
    fs::create_dir_all(&real_pkg).expect("create real pkg");
    let real_file = real_pkg.join("index.js");
    fs::write(&real_file, "v0").expect("write real file");
    fs::OpenOptions::new()
      .write(true)
      .open(&real_file)
      .expect("open real file")
      .set_modified(past)
      .expect("age real file");

    let link_pkg = links.join(format!("pkg_{i:02}"));
    std::os::unix::fs::symlink(&real_pkg, &link_pkg).expect("create symlink");
    link_files.push(link_pkg.join("index.js"));
    link_dirs.push(link_pkg);
  }

  let (tx, mut rx) = mpsc::unbounded_channel();
  let recorder = DeleteRecorder {
    agg_deleted: Arc::new(Mutex::new(FxHashSet::default())),
    raw_deleted: Arc::new(Mutex::new(FxHashSet::default())),
    errors: Arc::new(Mutex::new(Vec::new())),
    tx,
  };
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      aggregate_timeout: Some(50),
      ..Default::default()
    },
    FsWatcherIgnored::None,
  );
  watcher
    .watch(
      (
        link_files.iter().map(InternedPath::from),
        Vec::new().into_iter(),
      ),
      (Vec::new().into_iter(), Vec::new().into_iter()),
      (Vec::new().into_iter(), Vec::new().into_iter()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  let target_link = &link_dirs[2];
  let target_file = &link_files[2];
  tokio::time::sleep(Duration::from_millis(120)).await;
  fs::remove_file(target_link).expect("unlink symlink pkg_02");

  let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
  loop {
    let agg_hit = recorder
      .agg_deleted
      .lock()
      .expect("lock agg_deleted")
      .contains(target_file.as_str());
    let raw_hit = recorder
      .raw_deleted
      .lock()
      .expect("lock raw_deleted")
      .contains(target_file.as_str());
    if agg_hit && raw_hit {
      break;
    }
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    assert!(
      !remaining.is_zero(),
      "timed out waiting for unlink notification on {target_file}: agg={agg_hit} raw={raw_hit}"
    );
    let _ = tokio::time::timeout(remaining, rx.recv()).await;
  }

  let (files_snapshot, _) = watcher.collect_time_info_entries();
  let entry = files_snapshot
    .iter()
    .find(|(p, _)| p == target_file.as_str())
    .map(|(_, e)| e);
  assert!(
    matches!(entry, Some(TimeInfoEntry::Null) | None),
    "expected Null snapshot after symlink unlink for {target_file}, got {entry:?}"
  );
  assert!(
    recorder.errors.lock().expect("lock errors").is_empty(),
    "unexpected watcher errors: {:?}",
    recorder.errors.lock().expect("lock errors")
  );
  watcher.close().await.expect("close watcher");
}

#[derive(Clone)]
struct DeleteRecorder {
  agg_deleted: Arc<Mutex<FxHashSet<String>>>,
  raw_deleted: Arc<Mutex<FxHashSet<String>>>,
  errors: Arc<Mutex<Vec<String>>>,
  tx: mpsc::UnboundedSender<()>,
}

impl EventAggregateHandler for DeleteRecorder {
  fn on_event_handle(&self, _changed: FxHashSet<String>, deleted: FxHashSet<String>) {
    self
      .agg_deleted
      .lock()
      .expect("lock agg_deleted")
      .extend(deleted);
    let _ = self.tx.send(());
  }

  fn on_error(&self, error: rspack_error::Error) {
    self
      .errors
      .lock()
      .expect("lock errors")
      .push(error.to_string());
  }
}

impl EventHandler for DeleteRecorder {
  fn on_delete(&self, path: String) -> rspack_error::Result<()> {
    self
      .raw_deleted
      .lock()
      .expect("lock raw_deleted")
      .insert(path);
    let _ = self.tx.send(());
    Ok(())
  }
}

#[tokio::test]
async fn macos_folded_ancestor_rename_deletes_descendant_files_and_nulls_snapshot() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let workspace = root.join("workspace");
  let other = root.join("other");

  let mut target_files = Vec::new();
  let mut all_files = Vec::new();
  let past = SystemTime::now() - Duration::from_secs(60);
  for i in 0..12 {
    let dir = workspace.join(format!("pkg_{i:02}"));
    fs::create_dir_all(&dir).expect("create target dir");
    let file = dir.join("index.js");
    fs::write(&file, "v0").expect("write target file");
    fs::OpenOptions::new()
      .write(true)
      .open(&file)
      .expect("open target file")
      .set_modified(past)
      .expect("age target file");
    target_files.push(file.clone());
    all_files.push(file);

    let sibling_dir = other.join(format!("c_{i:02}"));
    fs::create_dir_all(&sibling_dir).expect("create control dir");
    let sibling_file = sibling_dir.join("index.js");
    fs::write(&sibling_file, "v0").expect("write control file");
    fs::OpenOptions::new()
      .write(true)
      .open(&sibling_file)
      .expect("open control file")
      .set_modified(past)
      .expect("age control file");
    all_files.push(sibling_file);
  }

  let (tx, mut rx) = mpsc::unbounded_channel();
  let recorder = DeleteRecorder {
    agg_deleted: Arc::new(Mutex::new(FxHashSet::default())),
    raw_deleted: Arc::new(Mutex::new(FxHashSet::default())),
    errors: Arc::new(Mutex::new(Vec::new())),
    tx,
  };
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(50),
      ..Default::default()
    },
    FsWatcherIgnored::None,
  );
  watcher
    .watch(
      (
        all_files.iter().map(InternedPath::from),
        Vec::new().into_iter(),
      ),
      (Vec::new().into_iter(), Vec::new().into_iter()),
      (Vec::new().into_iter(), Vec::new().into_iter()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  tokio::time::sleep(Duration::from_millis(120)).await;
  let moved = root.join("workspace_moved");
  fs::rename(&workspace, &moved).expect("rename folded ancestor workspace");

  let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
  loop {
    let agg_count = {
      let guard = recorder.agg_deleted.lock().expect("lock agg_deleted");
      target_files
        .iter()
        .filter(|f| guard.contains(f.as_str()))
        .count()
    };
    let raw_count = {
      let guard = recorder.raw_deleted.lock().expect("lock raw_deleted");
      target_files
        .iter()
        .filter(|f| guard.contains(f.as_str()))
        .count()
    };
    if agg_count == target_files.len() && raw_count == target_files.len() {
      break;
    }
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    assert!(
      !remaining.is_zero(),
      "timed out waiting for deletions after renaming folded ancestor: agg={agg_count}/{} raw={raw_count}/{}",
      target_files.len(),
      target_files.len()
    );
    let _ = tokio::time::timeout(remaining, rx.recv()).await;
  }

  let (files_snapshot, _) = watcher.collect_time_info_entries();
  for file in &target_files {
    let entry = files_snapshot
      .iter()
      .find(|(p, _)| p == file.as_str())
      .map(|(_, e)| e);
    assert!(
      matches!(entry, Some(TimeInfoEntry::Null) | None),
      "expected Null snapshot after ancestor rename for {file}, got {entry:?}"
    );
  }
  assert!(
    recorder.errors.lock().expect("lock errors").is_empty(),
    "unexpected watcher errors: {:?}",
    recorder.errors.lock().expect("lock errors")
  );
  watcher.close().await.expect("close watcher");
}
