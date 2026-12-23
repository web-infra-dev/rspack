#![cfg(target_os = "macos")]

use std::{
  fs,
  sync::{Arc, Mutex},
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, FsWatcherOptions, TimeInfoEntry,
};
use tokio::sync::mpsc;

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

  let (recorder, mut rx) = EventRecorder::new();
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
struct EventRecorder {
  agg_changed: Arc<Mutex<FxHashSet<String>>>,
  agg_deleted: Arc<Mutex<FxHashSet<String>>>,
  raw_deleted: Arc<Mutex<FxHashSet<String>>>,
  errors: Arc<Mutex<Vec<String>>>,
  tx: mpsc::UnboundedSender<()>,
}

impl EventRecorder {
  fn new() -> (Self, mpsc::UnboundedReceiver<()>) {
    let (tx, rx) = mpsc::unbounded_channel();
    (
      Self {
        agg_changed: Arc::new(Mutex::new(FxHashSet::default())),
        agg_deleted: Arc::new(Mutex::new(FxHashSet::default())),
        raw_deleted: Arc::new(Mutex::new(FxHashSet::default())),
        errors: Arc::new(Mutex::new(Vec::new())),
        tx,
      },
      rx,
    )
  }
}

impl EventAggregateHandler for EventRecorder {
  fn on_event_handle(&self, changed: FxHashSet<String>, deleted: FxHashSet<String>) {
    self
      .agg_changed
      .lock()
      .expect("lock agg_changed")
      .extend(changed);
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
    let _ = self.tx.send(());
  }
}

impl EventHandler for EventRecorder {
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

  let (recorder, mut rx) = EventRecorder::new();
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

#[tokio::test]
async fn macos_in_flight_delete_during_reduce_plan_fold_is_not_lost() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let src = root.join("src");
  let past = SystemTime::now() - Duration::from_secs(60);

  let mut files = Vec::new();
  for i in 0..21 {
    let dir = src.join(format!("d{i:02}"));
    fs::create_dir_all(&dir).expect("create dir");
    let file = dir.join("index.js");
    fs::write(&file, "v0").expect("write file");
    fs::OpenOptions::new()
      .write(true)
      .open(&file)
      .expect("open file")
      .set_modified(past)
      .expect("age file");
    files.push(file);
  }

  let (recorder, mut rx) = EventRecorder::new();
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(50),
      ..Default::default()
    },
    FsWatcherIgnored::None,
  );

  // Watch 20 dirs first (20 == macOS limit, no folding yet).
  watcher
    .watch(
      (
        files[..20].iter().map(InternedPath::from),
        Vec::new().into_iter(),
      ),
      (Vec::new().into_iter(), Vec::new().into_iter()),
      (Vec::new().into_iter(), Vec::new().into_iter()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  let target = &files[0];
  let (before_snapshot, _) = watcher.collect_time_info_entries();
  assert!(
    before_snapshot
      .iter()
      .any(|(p, e)| p == target.as_str() && matches!(e, TimeInfoEntry::Entry { .. })),
    "expected {target} recorded before delete"
  );

  // Delete `d00/index.js` and immediately add the 21st dir `d20/index.js` so
  // `reduce_plan` folds `src/d00..d20` into `src (Recursive)` while the delete
  // FSEvent is still in flight.
  fs::remove_file(target).expect("delete d00/index.js");
  watcher
    .watch(
      (
        std::iter::once(InternedPath::from(&files[20])),
        Vec::new().into_iter(),
      ),
      (Vec::new().into_iter(), Vec::new().into_iter()),
      (Vec::new().into_iter(), Vec::new().into_iter()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
  loop {
    let agg_seen = recorder
      .agg_deleted
      .lock()
      .expect("lock agg_deleted")
      .contains(target.as_str());
    let raw_seen = recorder
      .raw_deleted
      .lock()
      .expect("lock raw_deleted")
      .contains(target.as_str());
    if agg_seen && raw_seen {
      break;
    }
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    assert!(
      !remaining.is_zero(),
      "timed out waiting for delete of {target} across fold transition (agg={agg_seen}, raw={raw_seen})"
    );
    let _ = tokio::time::timeout(remaining, rx.recv()).await;
  }

  let (after_snapshot, _) = watcher.collect_time_info_entries();
  let target_entry = after_snapshot
    .iter()
    .find(|(p, _)| p == target.as_str())
    .map(|(_, e)| e);
  assert!(
    matches!(target_entry, Some(TimeInfoEntry::Null) | None),
    "expected Null snapshot for deleted {target}, got {target_entry:?}"
  );
  let untouched = &files[1];
  let untouched_entry = after_snapshot
    .iter()
    .find(|(p, _)| p == untouched.as_str())
    .map(|(_, e)| e);
  assert!(
    matches!(untouched_entry, Some(TimeInfoEntry::Entry { .. })),
    "expected untouched {untouched} to remain Entry, got {untouched_entry:?}"
  );
  assert!(
    recorder.errors.lock().expect("lock errors").is_empty(),
    "unexpected watcher errors: {:?}",
    recorder.errors.lock().expect("lock errors")
  );
  watcher.close().await.expect("close watcher");
}

async fn wait_for_stream_ready(
  probe_file: &rspack_paths::Utf8Path,
  recorder: &EventRecorder,
  rx: &mut mpsc::UnboundedReceiver<()>,
) {
  let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
  for i in 0..50 {
    fs::write(probe_file, format!("warmup-{i}")).expect("write warmup");
    let step = tokio::time::Instant::now() + Duration::from_millis(200);
    while tokio::time::Instant::now() < step {
      if recorder
        .agg_changed
        .lock()
        .expect("lock agg_changed")
        .contains(probe_file.as_str())
      {
        recorder
          .agg_changed
          .lock()
          .expect("lock agg_changed")
          .clear();
        return;
      }
      let wait = step
        .min(deadline)
        .saturating_duration_since(tokio::time::Instant::now());
      if wait.is_zero() {
        break;
      }
      let _ = tokio::time::timeout(wait, rx.recv()).await;
    }
    assert!(
      tokio::time::Instant::now() < deadline,
      "timed out waiting for FSEvents stream warmup on {probe_file}"
    );
  }
}

#[tokio::test]
async fn macos_folded_root_replaced_by_symlink_to_target_keeps_target_events() {
  // Regression for #275: replacing a folded recursive root `group/pkg` with a
  // symlink pointing to an independently watched `group/target` must not cause
  // notify's `Unwatch("group/pkg")` to canonicalize and remove `group/target`.
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let past = SystemTime::now() - Duration::from_secs(60);

  let mut files = Vec::new();
  for name in ["target", "pkg"] {
    for i in 0..12 {
      let dir = root.join(format!("group/{name}/{name}_{i:02}"));
      fs::create_dir_all(&dir).expect("create dir");
      let file = dir.join("index.js");
      fs::write(&file, "old").expect("write file");
      fs::OpenOptions::new()
        .write(true)
        .open(&file)
        .expect("open file")
        .set_modified(past)
        .expect("age file");
      files.push(file);
    }
  }
  for i in 0..12 {
    let dir = root.join(format!("group/top_{i:02}"));
    fs::create_dir_all(&dir).expect("create top dir");
    let file = dir.join("index.js");
    fs::write(&file, "old").expect("write top file");
    fs::OpenOptions::new()
      .write(true)
      .open(&file)
      .expect("open top file")
      .set_modified(past)
      .expect("age top file");
    files.push(file);
  }

  let (recorder, mut rx) = EventRecorder::new();
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(50),
      ..Default::default()
    },
    FsWatcherIgnored::None,
  );
  watcher
    .watch(
      (files.iter().map(InternedPath::from), Vec::new().into_iter()),
      (Vec::new().into_iter(), Vec::new().into_iter()),
      (Vec::new().into_iter(), Vec::new().into_iter()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  let target_file = root.join("group/target/target_00/index.js");
  wait_for_stream_ready(&target_file, &recorder, &mut rx).await;
  let pkg = root.join("group/pkg");
  let target_dir = root.join("group/target");
  let backup = root.join("pkg_backup");
  fs::rename(&pkg, &backup).expect("move pkg aside");
  std::os::unix::fs::symlink(&target_dir, &pkg).expect("symlink pkg -> target");

  let pkg_first = root.join("group/pkg/pkg_00/index.js");
  let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
  loop {
    if recorder
      .agg_deleted
      .lock()
      .expect("lock agg_deleted")
      .contains(pkg_first.as_str())
    {
      break;
    }
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    assert!(!remaining.is_zero(), "timed out waiting for pkg_00 delete");
    let _ = tokio::time::timeout(remaining, rx.recv()).await;
  }

  recorder
    .agg_changed
    .lock()
    .expect("lock agg_changed")
    .clear();
  fs::write(&target_file, "updated-after-symlink-swap").expect("edit target file");

  let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
  loop {
    if recorder
      .agg_changed
      .lock()
      .expect("lock agg_changed")
      .contains(target_file.as_str())
    {
      break;
    }
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    assert!(
      !remaining.is_zero(),
      "timed out waiting for target edit after symlink replacement"
    );
    let _ = tokio::time::timeout(remaining, rx.recv()).await;
  }

  assert!(
    recorder.errors.lock().expect("lock errors").is_empty(),
    "unexpected watcher errors: {:?}",
    recorder.errors.lock().expect("lock errors")
  );
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn macos_folded_root_replaced_by_symlink_to_empty_emits_deletes_without_errors() {
  // Regression for #276: replacing a folded 20-subdir `pkg` with a symlink to
  // an empty directory must emit all 20 deletions and report zero errors.
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let past = SystemTime::now() - Duration::from_secs(60);

  let empty = root.join("empty");
  fs::create_dir_all(&empty).expect("create empty");
  let mut pkg_files = Vec::new();
  let mut all_files = Vec::new();
  for i in 0..20 {
    let dir = root.join(format!("pkg/d{i:02}"));
    fs::create_dir_all(&dir).expect("create dir");
    let file = dir.join("index.js");
    fs::write(&file, "old").expect("write file");
    fs::OpenOptions::new()
      .write(true)
      .open(&file)
      .expect("open file")
      .set_modified(past)
      .expect("age file");
    pkg_files.push(file.clone());
    all_files.push(file);
  }
  let control = root.join("control/index.js");
  fs::create_dir_all(root.join("control")).expect("create control");
  fs::write(&control, "old").expect("write control");
  all_files.push(control.clone());

  let (recorder, mut rx) = EventRecorder::new();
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

  wait_for_stream_ready(&control, &recorder, &mut rx).await;
  let pkg = root.join("pkg");
  let backup = root.join("pkg_backup");
  fs::rename(&pkg, &backup).expect("move pkg aside");
  std::os::unix::fs::symlink(&empty, &pkg).expect("symlink pkg -> empty");

  let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
  loop {
    let deleted_count = {
      let guard = recorder.agg_deleted.lock().expect("lock agg_deleted");
      pkg_files
        .iter()
        .filter(|f| guard.contains(f.as_str()))
        .count()
    };
    if deleted_count == pkg_files.len() {
      break;
    }
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    assert!(
      !remaining.is_zero(),
      "timed out waiting for all 20 pkg deletes (got {deleted_count}/20)"
    );
    let _ = tokio::time::timeout(remaining, rx.recv()).await;
  }

  assert!(
    recorder.errors.lock().expect("lock errors").is_empty(),
    "unexpected watcher errors: {:?}",
    recorder.errors.lock().expect("lock errors")
  );
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn macos_folded_root_replaced_with_same_name_dir_continues_reporting_edits() {
  // End-to-end regression: when `src/d00..d20` are folded into `src (Recursive)`
  // with NO `DirNode` on `src` itself, replacing `src` as a whole with a new
  // directory containing the same `d00..d20` subdirs must reinstall the OS watch
  // on the new `src` inode so subsequent edits inside `src/d00` are still reported.
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let past = SystemTime::now() - Duration::from_secs(60);

  let src = root.join("src");
  let staged = root.join("staged_src");
  let mut files = Vec::new();
  for i in 0..21 {
    for base in [&src, &staged] {
      let dir = base.join(format!("d{i:02}"));
      fs::create_dir_all(&dir).expect("create dir");
      let file = dir.join("index.js");
      fs::write(&file, if base == &src { "v0" } else { "v1" }).expect("write file");
      let mtime = if base == &staged && i == 0 {
        SystemTime::now()
      } else {
        past
      };
      fs::OpenOptions::new()
        .write(true)
        .open(&file)
        .expect("open file")
        .set_modified(mtime)
        .expect("age file");
    }
    files.push(src.join(format!("d{i:02}/index.js")));
  }

  let (recorder, mut rx) = EventRecorder::new();
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(50),
      ..Default::default()
    },
    FsWatcherIgnored::None,
  );
  watcher
    .watch(
      (files.iter().map(InternedPath::from), Vec::new().into_iter()),
      (Vec::new().into_iter(), Vec::new().into_iter()),
      (Vec::new().into_iter(), Vec::new().into_iter()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  wait_for_stream_ready(&files[20], &recorder, &mut rx).await;
  let backup = root.join("src_backup");
  fs::rename(&src, &backup).expect("move old src aside");
  fs::rename(&staged, &src).expect("move new src into place");

  // Wait for the replacement's own scan/RescanAll event on `d00/index.js` first,
  // then clear the recorder so the subsequent edit cannot be satisfied by RescanAll.
  let target = &files[0];
  let replace_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
  loop {
    if recorder
      .agg_changed
      .lock()
      .expect("lock agg_changed")
      .contains(target.as_str())
    {
      break;
    }
    let remaining = replace_deadline.saturating_duration_since(tokio::time::Instant::now());
    assert!(
      !remaining.is_zero(),
      "timed out waiting for replacement event on {target}"
    );
    let _ = tokio::time::timeout(remaining, rx.recv()).await;
  }
  tokio::time::sleep(Duration::from_millis(200)).await;
  while rx.try_recv().is_ok() {}
  recorder
    .agg_changed
    .lock()
    .expect("lock agg_changed")
    .clear();

  // Single post-replacement edit must be delivered by the reinstalled FSEvents watch.
  fs::write(target, "v2-after-whole-dir-replace").expect("edit replaced d00/index.js");
  let edit_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
  loop {
    if recorder
      .agg_changed
      .lock()
      .expect("lock agg_changed")
      .contains(target.as_str())
    {
      break;
    }
    let remaining = edit_deadline.saturating_duration_since(tokio::time::Instant::now());
    assert!(
      !remaining.is_zero(),
      "timed out waiting for post-replacement edit on {target}"
    );
    let _ = tokio::time::timeout(remaining, rx.recv()).await;
  }

  assert!(
    recorder.errors.lock().expect("lock errors").is_empty(),
    "unexpected watcher errors: {:?}",
    recorder.errors.lock().expect("lock errors")
  );
  watcher.close().await.expect("close watcher");
}
