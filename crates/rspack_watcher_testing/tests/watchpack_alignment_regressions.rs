#[allow(dead_code)]
mod accuracy;

use std::{
  fs,
  sync::{Arc, Mutex},
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsEventKind, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
  TimeInfoEntry,
};
use tokio::{sync::Notify, time::sleep};

fn intern(path: impl AsRef<Path>) -> InternedPath {
  InternedPath::from(path.as_ref())
}

fn set_aged(path: &Path) {
  accuracy::set_modified(&intern(path), SystemTime::now() - Duration::from_secs(60));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecordedRawKind {
  Change,
  Remove,
  ContextRemove,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct RecordedEvents {
  raw_changes: Vec<String>,
  raw_deletes: Vec<String>,
  raw_order: Vec<(String, RecordedRawKind)>,
  context_removals: Vec<String>,
  agg_changed: Vec<String>,
  agg_deleted: Vec<String>,
}

#[derive(Clone, Default)]
struct RecordingHandler(Arc<Mutex<RecordedEvents>>);

impl RecordingHandler {
  fn clear(&self) {
    let mut rec = self.0.lock().expect("recorder lock poisoned");
    rec.raw_changes.clear();
    rec.raw_deletes.clear();
    rec.raw_order.clear();
    rec.context_removals.clear();
    rec.agg_changed.clear();
    rec.agg_deleted.clear();
  }

  fn snapshot_all(&self) -> RecordedEvents {
    self.0.lock().expect("recorder lock poisoned").clone()
  }
}

impl EventAggregateHandler for RecordingHandler {
  fn on_event_handle(&self, changed: FxHashSet<String>, deleted: FxHashSet<String>) {
    let mut rec = self.0.lock().expect("recorder lock poisoned");
    rec.agg_changed.extend(changed);
    rec.agg_deleted.extend(deleted);
  }

  fn on_error(&self, error: rspack_error::Error) {
    panic!("unexpected watcher error: {error}");
  }
}

impl EventHandler for RecordingHandler {
  fn on_change(&self, path: String) -> rspack_error::Result<()> {
    let mut rec = self.0.lock().expect("recorder lock poisoned");
    rec.raw_order.push((path.clone(), RecordedRawKind::Change));
    rec.raw_changes.push(path);
    Ok(())
  }

  fn on_delete(&self, path: String) -> rspack_error::Result<()> {
    let mut rec = self.0.lock().expect("recorder lock poisoned");
    rec.raw_order.push((path.clone(), RecordedRawKind::Remove));
    rec.raw_deletes.push(path);
    Ok(())
  }

  fn on_context_remove(&self, path: String) -> rspack_error::Result<()> {
    let mut rec = self.0.lock().expect("recorder lock poisoned");
    rec
      .raw_order
      .push((path.clone(), RecordedRawKind::ContextRemove));
    rec.context_removals.push(path);
    Ok(())
  }
}

async fn wait_until(predicate: impl Fn() -> bool, label: &str) {
  let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  loop {
    if predicate() {
      return;
    }
    assert!(
      tokio::time::Instant::now() < deadline,
      "timed out waiting for {label}"
    );
    sleep(Duration::from_millis(25)).await;
  }
}

#[tokio::test]
async fn renamed_old_mtime_file_into_missing_during_initial_scan_emits_change_and_live_safe_time() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let dir = root.join("src");
  fs::create_dir(&dir).expect("create src");
  let gate = dir.join("gate");
  let file = dir.join("child.js");
  let staged = root.join("staged");
  let marker = dir.join("ready.js");
  for p in [&gate, &staged, &marker] {
    fs::write(p, "0").expect("write seed file");
    set_aged(p);
  }
  set_aged(&dir);

  let entered = Arc::new(Notify::new());
  let release = Arc::new(Notify::new());
  let entered_cb = Arc::clone(&entered);
  let release_cb = Arc::clone(&release);
  let ignored = FsWatcherIgnored::Function(Arc::new(move |p: String| {
    let entered = Arc::clone(&entered_cb);
    let release = Arc::clone(&release_cb);
    Box::pin(async move {
      if Path::new(&p).ends_with("gate") {
        entered.notify_one();
        release.notified().await;
        return true;
      }
      false
    })
  }));

  let recorder = RecordingHandler::default();
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(30),
      ..Default::default()
    },
    ignored,
  );
  let watch = watcher.watch(
    (std::iter::once(intern(&marker)), std::iter::empty()),
    (std::iter::empty(), std::iter::empty()),
    (std::iter::once(intern(&file)), std::iter::empty()),
    SystemTime::now(),
    Box::new(recorder.clone()),
    Box::new(recorder.clone()),
  );

  tokio::time::timeout(Duration::from_secs(5), entered.notified())
    .await
    .expect("initial scan should reach ignored gate");
  fs::rename(&staged, &file).expect("rename aged file into missing target");
  sleep(Duration::from_millis(450)).await;
  release.notify_one();
  watch.await;

  let file_str = file.as_str();
  wait_until(
    || {
      let rec = recorder.0.lock().expect("recorder lock poisoned");
      rec.raw_changes.iter().any(|p| p == file_str) && rec.agg_changed.iter().any(|p| p == file_str)
    },
    "raw and aggregated change for renamed aged file during initial scan",
  )
  .await;

  let (files, _) = watcher.collect_time_info_entries();
  let entry = files
    .into_iter()
    .find(|(p, _)| p == file_str)
    .map(|(_, entry)| entry)
    .expect("snapshot should include child.js");
  match entry {
    TimeInfoEntry::Entry {
      safe_time,
      timestamp,
      ..
    } => assert!(
      safe_time.saturating_sub(timestamp) > 30_000,
      "expected live safe_time > timestamp + 30s, got safe_time={safe_time}, timestamp={timestamp}"
    ),
    other => panic!("expected Entry for child.js, got {other:?}"),
  }

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn ignored_file_edit_does_not_mark_directory_outdated_on_attach() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let dir = root.join("src");
  fs::create_dir(&dir).expect("create src");
  let gate = dir.join("gate");
  let marker = dir.join("ready.js");
  for p in [&gate, &marker] {
    fs::write(p, "0").expect("write seed file");
    set_aged(p);
  }
  set_aged(&dir);

  let ignored = FsWatcherIgnored::Function(Arc::new(|p: String| {
    Box::pin(async move { Path::new(&p).ends_with("gate") })
  }));

  let recorder = RecordingHandler::default();
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(30),
      ..Default::default()
    },
    ignored,
  );
  watcher
    .watch(
      (std::iter::once(intern(&marker)), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  sleep(Duration::from_millis(200)).await;
  let since = SystemTime::now();
  sleep(Duration::from_millis(50)).await;
  fs::write(&gate, "changed").expect("edit ignored gate file");
  sleep(Duration::from_millis(300)).await;
  recorder.clear();

  watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (std::iter::once(intern(&dir)), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      since,
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;
  sleep(Duration::from_millis(500)).await;
  assert_eq!(
    recorder.snapshot_all(),
    RecordedEvents::default(),
    "editing an ignored file must not mark its directory outdated on attach"
  );

  fs::write(&marker, "1").expect("touch marker");
  let marker_str = marker.as_str();
  wait_until(
    || {
      recorder
        .0
        .lock()
        .expect("recorder lock poisoned")
        .agg_changed
        .iter()
        .any(|p| p == marker_str)
    },
    "marker change notification",
  )
  .await;

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn missing_existing_directory_does_not_watch_nested_files_or_leak_snapshot() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let dir = root.join("src");
  let nested = dir.join("nested");
  let deep = nested.join("deep.js");
  let marker = root.join("ready.js");
  fs::create_dir_all(&nested).expect("create src/nested");
  fs::write(&deep, "0").expect("write deep.js");
  fs::write(&marker, "0").expect("write ready.js");
  set_aged(&deep);
  set_aged(&nested);
  set_aged(&dir);
  set_aged(&marker);

  let recorder = RecordingHandler::default();
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(30),
      ..Default::default()
    },
    FsWatcherIgnored::None,
  );
  watcher
    .watch(
      (std::iter::once(intern(&marker)), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::once(intern(&dir)), std::iter::empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  sleep(Duration::from_millis(200)).await;
  recorder.clear();
  fs::write(&deep, "1").expect("edit nested deep.js");
  sleep(Duration::from_millis(500)).await;
  assert_eq!(
    recorder.snapshot_all(),
    RecordedEvents::default(),
    "editing a nested file inside a missing-registered directory must stay silent"
  );

  let (files, _) = watcher.collect_time_info_entries();
  let deep_str = deep.as_str();
  assert!(
    !files.iter().any(|(p, _)| p == deep_str),
    "snapshot must not leak nested file {deep_str} for missing-registered directory"
  );

  fs::write(&marker, "1").expect("touch marker");
  let marker_str = marker.as_str();
  wait_until(
    || {
      recorder
        .0
        .lock()
        .expect("recorder lock poisoned")
        .agg_changed
        .iter()
        .any(|p| p == marker_str)
    },
    "marker change notification",
  )
  .await;

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn missing_path_swapping_between_dir_and_file_reports_remove_change_and_aggregates_changed() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let src = root.join("src");
  fs::create_dir(&src).expect("create src");
  let config_dir_to_file = src.join("config_dir_to_file");
  let config_file_to_dir = src.join("config_file_to_dir");
  let staged = root.join("staged");
  let marker = src.join("ready.js");
  fs::write(&staged, "aged").expect("write staged");
  fs::write(&marker, "0").expect("write ready.js");
  set_aged(&staged);
  set_aged(&marker);
  set_aged(&src);

  let recorder = RecordingHandler::default();
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(150),
      ..Default::default()
    },
    FsWatcherIgnored::None,
  );
  watcher
    .watch(
      (std::iter::once(intern(&marker)), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (
        [intern(&config_dir_to_file), intern(&config_file_to_dir)].into_iter(),
        std::iter::empty(),
      ),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  // 1. Directory -> aged renamed file.
  fs::create_dir(&config_dir_to_file).expect("create config dir");
  let d2f_str = config_dir_to_file.as_str();
  wait_until(
    || {
      recorder
        .0
        .lock()
        .expect("recorder lock poisoned")
        .agg_changed
        .iter()
        .any(|p| p == d2f_str)
    },
    "initial dir creation for missing target",
  )
  .await;
  recorder.clear();

  fs::remove_dir(&config_dir_to_file).expect("remove config dir");
  fs::rename(&staged, &config_dir_to_file).expect("rename aged file into config path");
  wait_until(
    || {
      let rec = recorder.0.lock().expect("recorder lock poisoned");
      rec.agg_changed.iter().any(|p| p == d2f_str) || rec.agg_deleted.iter().any(|p| p == d2f_str)
    },
    "dir->file swap aggregated event",
  )
  .await;
  let snap = recorder.snapshot_all();
  assert!(
    snap.agg_changed.iter().any(|p| p == d2f_str) && !snap.agg_deleted.iter().any(|p| p == d2f_str),
    "dir->file swap must aggregate as changed, got {snap:?}"
  );
  let d2f_raw: Vec<RecordedRawKind> = snap
    .raw_order
    .iter()
    .filter(|(p, _)| p == d2f_str)
    .map(|(_, kind)| *kind)
    .collect();
  assert!(
    d2f_raw.first() == Some(&RecordedRawKind::Remove)
      && d2f_raw.last() == Some(&RecordedRawKind::Change),
    "dir->file swap raw events must start with remove and end with change, got {d2f_raw:?}"
  );
  let (files, _) = watcher.collect_time_info_entries();
  assert!(
    matches!(
      files.iter().find(|(p, _)| p == d2f_str).map(|(_, e)| e),
      Some(TimeInfoEntry::Entry { .. })
    ),
    "dir->file swap snapshot must record file Entry, got {files:?}"
  );

  // 2. File -> directory.
  fs::write(&config_file_to_dir, "0").expect("create config file");
  let f2d_str = config_file_to_dir.as_str();
  wait_until(
    || {
      recorder
        .0
        .lock()
        .expect("recorder lock poisoned")
        .agg_changed
        .iter()
        .any(|p| p == f2d_str)
    },
    "initial file creation for missing target",
  )
  .await;
  recorder.clear();

  fs::remove_file(&config_file_to_dir).expect("remove config file");
  fs::create_dir(&config_file_to_dir).expect("create config dir");
  wait_until(
    || {
      let rec = recorder.0.lock().expect("recorder lock poisoned");
      rec.agg_changed.iter().any(|p| p == f2d_str) || rec.agg_deleted.iter().any(|p| p == f2d_str)
    },
    "file->dir swap aggregated event",
  )
  .await;
  let snap = recorder.snapshot_all();
  assert!(
    snap.agg_changed.iter().any(|p| p == f2d_str) && !snap.agg_deleted.iter().any(|p| p == f2d_str),
    "file->dir swap must aggregate as changed, got {snap:?}"
  );
  let f2d_raw: Vec<RecordedRawKind> = snap
    .raw_order
    .iter()
    .filter(|(p, _)| p == f2d_str)
    .map(|(_, kind)| *kind)
    .collect();
  assert!(
    f2d_raw.first() == Some(&RecordedRawKind::Remove)
      && f2d_raw.last() == Some(&RecordedRawKind::Change),
    "file->dir swap raw events must start with remove and end with change, got {f2d_raw:?}"
  );
  let (files, _) = watcher.collect_time_info_entries();
  assert!(
    matches!(
      files.iter().find(|(p, _)| p == f2d_str).map(|(_, e)| e),
      Some(TimeInfoEntry::ExistenceOnlyTimeEntry)
    ),
    "file->dir swap snapshot must record ExistenceOnlyTimeEntry, got {files:?}"
  );

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn injected_virtual_file_removal_notifies_watched_directory() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let src = root.join("src");
  fs::create_dir(&src).expect("create src");
  let marker = root.join("ready.js");
  fs::write(&marker, "0").expect("write ready.js");
  set_aged(&marker);
  set_aged(&src);

  let recorder = RecordingHandler::default();
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(30),
      ..Default::default()
    },
    FsWatcherIgnored::None,
  );
  watcher
    .watch(
      (std::iter::once(intern(&marker)), std::iter::empty()),
      (std::iter::once(intern(&src)), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  sleep(Duration::from_millis(100)).await;
  recorder.clear();

  let virtual_file = src.join("virtual.js");
  watcher.trigger_event(&intern(&virtual_file), FsEventKind::Remove);

  let src_str = src.as_str();
  let virtual_str = virtual_file.as_str();
  wait_until(
    || {
      let rec = recorder.0.lock().expect("recorder lock poisoned");
      rec.context_removals.iter().any(|p| p == virtual_str)
        && rec.agg_changed.iter().any(|p| p == src_str)
    },
    "context removal and directory change for injected virtual file removal",
  )
  .await;

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn file_replaced_by_aged_dir_with_parent_dir_watched_preserves_context_remove_order() {
  for direct in [true, false] {
    let tmp = tempfile::tempdir().expect("create tempdir");
    let root = tmp
      .path()
      .canonicalize()
      .expect("canonicalize tempdir")
      .assert_utf8();
    let src = root.join("src");
    let target = src.join("config");
    let stage = root.join("staged");
    let marker = root.join("ready.js");
    fs::create_dir(&src).expect("create src");
    fs::create_dir(&stage).expect("create staged dir");
    fs::write(&marker, "0").expect("write ready.js");
    if direct {
      fs::write(&target, "old").expect("write initial target file");
      set_aged(&target);
    }
    set_aged(&stage);
    set_aged(&marker);
    set_aged(&src);

    let recorder = RecordingHandler::default();
    let watcher = FsWatcher::new(
      FsWatcherOptions {
        aggregate_timeout: Some(150),
        ..Default::default()
      },
      FsWatcherIgnored::None,
    );
    watcher
      .watch(
        (
          std::iter::once(intern(&marker)).chain(direct.then(|| intern(&target))),
          std::iter::empty(),
        ),
        (std::iter::once(intern(&src)), std::iter::empty()),
        (
          (!direct).then(|| intern(&target)).into_iter(),
          std::iter::empty(),
        ),
        SystemTime::now(),
        Box::new(recorder.clone()),
        Box::new(recorder.clone()),
      )
      .await;

    let target_str = target.as_str();
    let src_str = src.as_str();
    if !direct {
      fs::write(&target, "old").expect("create target file for missing mode");
      wait_until(
        || {
          let rec = recorder.0.lock().expect("recorder lock poisoned");
          rec.agg_changed.iter().any(|p| p == target_str)
            && rec.agg_changed.iter().any(|p| p == src_str)
        },
        "initial missing target file creation",
      )
      .await;
    } else {
      sleep(Duration::from_millis(150)).await;
    }
    recorder.clear();

    fs::remove_file(&target).expect("remove target file");
    fs::rename(&stage, &target).expect("rename aged directory into target path");

    wait_until(
      || {
        let rec = recorder.0.lock().expect("recorder lock poisoned");
        (rec.agg_changed.iter().any(|p| p == target_str)
          || rec.agg_deleted.iter().any(|p| p == target_str))
          && rec.agg_changed.iter().any(|p| p == src_str)
      },
      "file->dir replacement aggregated event with parent dir watched",
    )
    .await;

    let snap = recorder.snapshot_all();
    assert!(
      snap.agg_changed.iter().any(|p| p == target_str)
        && snap.agg_changed.iter().any(|p| p == src_str)
        && !snap.agg_deleted.iter().any(|p| p == target_str),
      "direct={direct}: expected target and src aggregated as changed, got {snap:?}"
    );
    let mut target_raw: Vec<RecordedRawKind> = snap
      .raw_order
      .iter()
      .filter(|(p, _)| p == target_str)
      .map(|(_, kind)| *kind)
      .collect();
    target_raw.dedup();
    let expected_cycle = [
      RecordedRawKind::Remove,
      RecordedRawKind::ContextRemove,
      RecordedRawKind::Change,
    ];
    assert!(
      !target_raw.is_empty()
        && target_raw.len().is_multiple_of(expected_cycle.len())
        && target_raw
          .chunks_exact(expected_cycle.len())
          .all(|chunk| chunk == expected_cycle),
      "direct={direct}: expected one or more Remove -> ContextRemove -> Change cycles, got {:?}",
      snap.raw_order
    );

    let (files, _) = watcher.collect_time_info_entries();
    assert!(
      matches!(
        files.iter().find(|(p, _)| p == target_str).map(|(_, e)| e),
        Some(TimeInfoEntry::ExistenceOnlyTimeEntry)
      ),
      "direct={direct}: expected ExistenceOnlyTimeEntry snapshot, got {files:?}"
    );

    watcher.close().await.expect("close watcher");
  }
}

#[tokio::test]
async fn dir_replaced_by_aged_dir_with_parent_dir_watched_ends_with_change() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let src = root.join("src");
  let target = src.join("config");
  let stage = root.join("staged");
  let marker = root.join("ready.js");
  fs::create_dir_all(&target).expect("create initial target dir");
  fs::create_dir(&stage).expect("create staged dir");
  fs::write(&marker, "0").expect("write ready.js");
  set_aged(&target);
  set_aged(&stage);
  set_aged(&marker);
  set_aged(&src);

  let recorder = RecordingHandler::default();
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(100),
      ..Default::default()
    },
    FsWatcherIgnored::None,
  );
  watcher
    .watch(
      (
        [intern(&marker), intern(&target)].into_iter(),
        std::iter::empty(),
      ),
      (std::iter::once(intern(&src)), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  // Allow any initial directory birthtime aggregate to flush before triggering the swap.
  sleep(Duration::from_millis(350)).await;
  wait_until(
    || {
      let (changed, deleted) = watcher.peek_aggregated();
      changed.is_empty() && deleted.is_empty()
    },
    "initial aggregate to settle",
  )
  .await;
  recorder.clear();

  fs::remove_dir(&target).expect("remove target dir");
  fs::rename(&stage, &target).expect("rename aged directory into target path");

  let target_str = target.as_str();
  let src_str = src.as_str();
  wait_until(
    || {
      let rec = recorder.0.lock().expect("recorder lock poisoned");
      (rec.agg_changed.iter().any(|p| p == target_str)
        || rec.agg_deleted.iter().any(|p| p == target_str))
        && rec.agg_changed.iter().any(|p| p == src_str)
    },
    "dir->dir replacement aggregated event with parent dir watched",
  )
  .await;

  let snap = recorder.snapshot_all();
  assert!(
    snap.agg_changed.iter().any(|p| p == target_str)
      && snap.agg_changed.iter().any(|p| p == src_str)
      && !snap.agg_deleted.iter().any(|p| p == target_str),
    "expected target and src aggregated as changed, got {snap:?}"
  );
  let mut target_raw: Vec<RecordedRawKind> = snap
    .raw_order
    .iter()
    .filter(|(p, _)| p == target_str)
    .map(|(_, kind)| *kind)
    .collect();
  target_raw.dedup();
  let expected_cycle = [
    RecordedRawKind::Remove,
    RecordedRawKind::ContextRemove,
    RecordedRawKind::Change,
  ];
  assert!(
    !target_raw.is_empty()
      && target_raw.len().is_multiple_of(expected_cycle.len())
      && target_raw
        .chunks_exact(expected_cycle.len())
        .all(|chunk| chunk == expected_cycle),
    "expected one or more Remove -> ContextRemove -> Change cycles, got {:?}",
    snap.raw_order
  );

  watcher.close().await.expect("close watcher");
}
