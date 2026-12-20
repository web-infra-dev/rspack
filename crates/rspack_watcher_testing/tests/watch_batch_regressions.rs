use std::{
  fs,
  sync::{Arc, Mutex},
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, TimeInfoEntries, TimeInfoEntry,
  testing::DirectoryAnalyzer,
};

fn intern(path: impl AsRef<Path>) -> InternedPath {
  InternedPath::from(path.as_ref())
}

fn find_entry<'a>(entries: &'a TimeInfoEntries, path: &Path) -> Option<&'a TimeInfoEntry> {
  entries
    .iter()
    .find(|(entry_path, _)| Path::new(entry_path) == path)
    .map(|(_, entry)| entry)
}

#[derive(Default)]
struct RecordedEvents {
  raw_changes: Vec<String>,
  raw_deletes: Vec<String>,
  agg_changed: Vec<String>,
  agg_deleted: Vec<String>,
}

#[derive(Clone, Default)]
struct RecordingHandler(Arc<Mutex<RecordedEvents>>);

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
    self
      .0
      .lock()
      .expect("recorder lock poisoned")
      .raw_changes
      .push(path);
    Ok(())
  }

  fn on_delete(&self, path: String) -> rspack_error::Result<()> {
    self
      .0
      .lock()
      .expect("recorder lock poisoned")
      .raw_deletes
      .push(path);
    Ok(())
  }
}

#[tokio::test]
async fn async_ignored_same_batch_absent_file_and_missing_emits_no_removal() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let keep = root.join("keep.js");
  let absent = root.join("x.js");
  fs::write(&keep, "keep").expect("write keep.js");

  let ignored = FsWatcherIgnored::Function(Arc::new(|_| {
    Box::pin(async {
      tokio::task::yield_now().await;
      false
    })
  }));
  let recorder = RecordingHandler::default();
  let watcher = FsWatcher::new(Default::default(), ignored);

  watcher
    .watch(
      (std::iter::once(intern(&keep)), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  watcher
    .watch(
      (std::iter::once(intern(&absent)), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::once(intern(&absent)), std::iter::empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  tokio::time::sleep(Duration::from_millis(150)).await;
  watcher.close().await.expect("close watcher");

  let rec = recorder.0.lock().expect("recorder lock poisoned");
  let absent_str = absent.as_str();
  assert!(
    !rec.raw_deletes.iter().any(|p| p == absent_str),
    "unexpected raw delete for {absent_str}: {:?}",
    rec.raw_deletes
  );
  assert!(
    !rec.agg_deleted.iter().any(|p| p == absent_str),
    "unexpected aggregated delete for {absent_str}: {:?}",
    rec.agg_deleted
  );
}

#[tokio::test]
async fn async_ignored_removing_leaf_dir_does_not_demote_through_ignored_ancestor() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let skip = root.join("skip");
  let leaf = skip.join("leaf");
  fs::create_dir_all(&leaf).expect("create root/skip/leaf");

  let skip_target = skip.clone();
  let ignored = FsWatcherIgnored::Function(Arc::new(move |candidate: String| {
    let is_skip = Path::new(&candidate) == skip_target;
    Box::pin(async move {
      tokio::task::yield_now().await;
      is_skip
    })
  }));

  let analyzer = DirectoryAnalyzer::with_options(ignored, false);
  let root_p = intern(&root);
  let leaf_p = intern(&leaf);

  analyzer
    .update(
      (vec![], vec![]),
      (vec![root_p.clone(), leaf_p.clone()], vec![]),
      (vec![], vec![]),
    )
    .await
    .expect("register root and leaf");
  analyzer
    .update((vec![], vec![]), (vec![], vec![]), (vec![], vec![]))
    .await
    .expect("flush scans");

  analyzer
    .update((vec![], vec![]), (vec![], vec![leaf_p]), (vec![], vec![]))
    .await
    .expect("remove leaf");

  let watched = analyzer.analyze();
  assert_eq!(
    watched.len(),
    1,
    "expected only root to remain watched, got: {watched:?}"
  );
  assert_eq!(
    watched[0].0, root_p,
    "expected root to remain watched, got: {watched:?}"
  );
}

#[tokio::test]
async fn moving_deleted_file_from_files_to_missing_clears_cached_time_info() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let file = root.join("a.js");
  fs::write(&file, "export default 1;").expect("write a.js");

  let analyzer = DirectoryAnalyzer::default();
  let file_p = intern(&file);

  analyzer
    .update(
      (vec![file_p.clone()], vec![]),
      (vec![], vec![]),
      (vec![], vec![]),
    )
    .await
    .expect("watch a.js");
  analyzer
    .update((vec![], vec![]), (vec![], vec![]), (vec![], vec![]))
    .await
    .expect("flush initial scan");

  let (files_before, _) = analyzer.collect_time_info_entries();
  assert!(
    matches!(
      find_entry(&files_before, &file),
      Some(TimeInfoEntry::Entry { .. })
    ),
    "expected Entry for {} before moving to missing",
    file.as_str()
  );

  fs::remove_file(&file).expect("delete a.js without OS event");
  analyzer
    .update(
      (vec![], vec![file_p.clone()]),
      (vec![], vec![]),
      (vec![file_p], vec![]),
    )
    .await
    .expect("move a.js from files to missing");

  let (files_after, _) = analyzer.collect_time_info_entries();
  assert!(
    !matches!(
      find_entry(&files_after, &file),
      Some(TimeInfoEntry::Entry { .. })
    ),
    "expected cached time for {} to be cleared after moving to missing, got: {:?}",
    file.as_str(),
    find_entry(&files_after, &file)
  );
}

#[tokio::test]
async fn watching_materialized_absent_dir_recovers_instead_of_emitting_remove() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let out = root.join("out");
  let seed = out.join("seed");
  let live = out.join("live.js");

  let recorder = RecordingHandler::default();
  let watcher = FsWatcher::new(Default::default(), FsWatcherIgnored::None);

  watcher
    .watch(
      (std::iter::once(intern(&seed)), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  fs::create_dir(&out).expect("materialize out dir");

  let start_before_dir_watch = SystemTime::now() - Duration::from_secs(10);
  watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (std::iter::once(intern(&out)), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      start_before_dir_watch,
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  let out_str = out.as_str();
  let live_str = live.as_str();
  let (_, dirs_after_watch) = watcher.collect_time_info_entries();
  assert!(
    matches!(
      find_entry(&dirs_after_watch, &out),
      Some(entry) if !matches!(entry, TimeInfoEntry::Null)
    ),
    "expected {} to be present in time info, got: {:?}",
    out_str,
    find_entry(&dirs_after_watch, &out)
  );

  fs::write(&live, "export default 'live';").expect("write live.js");
  let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  loop {
    let saw_live = recorder
      .0
      .lock()
      .expect("recorder lock poisoned")
      .raw_changes
      .iter()
      .any(|p| p == live_str);
    if saw_live {
      break;
    }
    assert!(
      tokio::time::Instant::now() < deadline,
      "timed out waiting for raw change on {live_str}"
    );
    tokio::time::sleep(Duration::from_millis(25)).await;
  }

  watcher.close().await.expect("close watcher");

  let rec = recorder.0.lock().expect("recorder lock poisoned");
  assert!(
    rec.raw_changes.iter().any(|p| p == out_str),
    "expected raw change for {out_str}, got: {:?}",
    rec.raw_changes
  );
  assert!(
    !rec.raw_deletes.iter().any(|p| p == out_str),
    "unexpected raw delete for {out_str}: {:?}",
    rec.raw_deletes
  );
  assert!(
    !rec.agg_deleted.iter().any(|p| p == out_str),
    "unexpected aggregated delete for {out_str}: {:?}",
    rec.agg_deleted
  );
}

#[tokio::test]
async fn async_ignored_unscanned_dir_same_batch_absent_file_and_missing_emits_no_removal() {
  use std::sync::atomic::{AtomicUsize, Ordering};

  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let sub = root.join("sub");
  let absent = sub.join("x.js");
  fs::create_dir(&sub).expect("create unscanned sub dir");

  let calls = Arc::new(AtomicUsize::new(0));
  let absent_target = absent.clone();
  let calls_cb = Arc::clone(&calls);
  let ignored = FsWatcherIgnored::Function(Arc::new(move |candidate: String| {
    let delay =
      Path::new(&candidate) == absent_target && calls_cb.fetch_add(1, Ordering::AcqRel) == 1;
    Box::pin(async move {
      if delay {
        tokio::time::sleep(Duration::from_millis(150)).await;
      }
      false
    })
  }));

  let recorder = RecordingHandler::default();
  let watcher = FsWatcher::new(Default::default(), ignored);
  watcher
    .watch(
      (std::iter::once(intern(&absent)), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::once(intern(&absent)), std::iter::empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  tokio::time::sleep(Duration::from_millis(150)).await;
  watcher.close().await.expect("close watcher");

  let rec = recorder.0.lock().expect("recorder lock poisoned");
  let absent_str = absent.as_str();
  assert!(
    !rec.raw_deletes.iter().any(|p| p == absent_str),
    "unexpected raw delete for {absent_str}: {:?}",
    rec.raw_deletes
  );
  assert!(
    !rec.agg_deleted.iter().any(|p| p == absent_str),
    "unexpected aggregated delete for {absent_str}: {:?}",
    rec.agg_deleted
  );
}

#[tokio::test]
async fn async_ignored_removing_leaf_while_adding_ignored_parent_keeps_only_root() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let skip = root.join("skip");
  let leaf = skip.join("leaf");
  fs::create_dir_all(&leaf).expect("create root/skip/leaf");

  let skip_target = skip.clone();
  let ignored = FsWatcherIgnored::Function(Arc::new(move |candidate: String| {
    let is_skip = Path::new(&candidate) == skip_target;
    Box::pin(async move {
      tokio::task::yield_now().await;
      is_skip
    })
  }));

  let analyzer = DirectoryAnalyzer::with_options(ignored, false);
  let root_p = intern(&root);
  let skip_p = intern(&skip);
  let leaf_p = intern(&leaf);

  analyzer
    .update(
      (vec![], vec![]),
      (vec![root_p.clone(), leaf_p.clone()], vec![]),
      (vec![], vec![]),
    )
    .await
    .expect("register root and leaf");
  analyzer
    .update((vec![], vec![]), (vec![], vec![]), (vec![], vec![]))
    .await
    .expect("flush scans");

  analyzer
    .update(
      (vec![], vec![]),
      (vec![skip_p], vec![leaf_p]),
      (vec![], vec![]),
    )
    .await
    .expect("add ignored skip while removing leaf");

  let watched = analyzer.analyze();
  assert_eq!(
    watched.len(),
    1,
    "expected only root to remain watched, got: {watched:?}"
  );
  assert_eq!(
    watched[0].0, root_p,
    "expected root to remain watched, got: {watched:?}"
  );
}

#[tokio::test]
async fn recovering_parent_dir_during_async_watch_keeps_absent_child_file_removal() {
  use std::sync::atomic::{AtomicBool, Ordering};

  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let out = root.join("out");
  let seed = out.join("seed");
  let child = out.join("x.js");

  let created_out = Arc::new(AtomicBool::new(false));
  let out_to_create = out.clone();
  let child_target = child.clone();
  let created_cb = Arc::clone(&created_out);
  let ignored = FsWatcherIgnored::Function(Arc::new(move |candidate: String| {
    let should_create =
      Path::new(&candidate) == child_target && !created_cb.swap(true, Ordering::AcqRel);
    let out_dir = out_to_create.clone();
    Box::pin(async move {
      if should_create {
        let _ = fs::create_dir(&out_dir);
      }
      false
    })
  }));

  let recorder = RecordingHandler::default();
  let watcher = FsWatcher::new(Default::default(), ignored);
  watcher
    .watch(
      (std::iter::once(intern(&seed)), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  watcher
    .watch(
      (std::iter::once(intern(&child)), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now() - Duration::from_secs(10),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  let child_str = child.as_str();
  let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  loop {
    let done = {
      let rec = recorder.0.lock().expect("recorder lock poisoned");
      rec.raw_deletes.iter().any(|p| p == child_str)
        && rec.agg_deleted.iter().any(|p| p == child_str)
    };
    if done {
      break;
    }
    assert!(
      tokio::time::Instant::now() < deadline,
      "timed out waiting for removal of absent child {child_str}"
    );
    tokio::time::sleep(Duration::from_millis(25)).await;
  }

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn switching_absent_dir_from_missing_to_directory_emits_initial_removal() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let out = root.join("out");
  let seed = out.join("seed");

  let recorder = RecordingHandler::default();
  let watcher = FsWatcher::new(Default::default(), FsWatcherIgnored::None);
  let past = SystemTime::now() - Duration::from_secs(10);

  watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (
        [intern(&out), intern(&seed)].into_iter(),
        std::iter::empty(),
      ),
      past,
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (std::iter::once(intern(&out)), std::iter::empty()),
      (std::iter::empty(), std::iter::once(intern(&out))),
      past,
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  let out_str = out.as_str();
  let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  loop {
    let done = {
      let rec = recorder.0.lock().expect("recorder lock poisoned");
      rec.raw_deletes.iter().any(|p| p == out_str) && rec.agg_deleted.iter().any(|p| p == out_str)
    };
    if done {
      break;
    }
    assert!(
      tokio::time::Instant::now() < deadline,
      "timed out waiting for initial removal of {out_str}"
    );
    tokio::time::sleep(Duration::from_millis(25)).await;
  }

  watcher.close().await.expect("close watcher");

  let rec = recorder.0.lock().expect("recorder lock poisoned");
  let raw_count = rec
    .raw_deletes
    .iter()
    .filter(|p| p.as_str() == out_str)
    .count();
  let agg_count = rec
    .agg_deleted
    .iter()
    .filter(|p| p.as_str() == out_str)
    .count();
  assert_eq!(
    raw_count, 1,
    "expected 1 raw delete for {out_str}: {:?}",
    rec.raw_deletes
  );
  assert_eq!(
    agg_count, 1,
    "expected 1 agg delete for {out_str}: {:?}",
    rec.agg_deleted
  );
}

#[tokio::test]
async fn trailing_slash_directory_masked_by_missing_emits_no_removal() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let out_a = root.join("out_a");
  let out_a_slash = format!("{out_a}/");
  let out_b = root.join("out_b");
  let out_b_slash = format!("{out_b}/");

  let recorder = RecordingHandler::default();
  let watcher = FsWatcher::new(Default::default(), FsWatcherIgnored::None);

  watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (
        [InternedPath::from(out_a_slash.as_str()), intern(&out_b)].into_iter(),
        std::iter::empty(),
      ),
      (
        [intern(&out_a), InternedPath::from(out_b_slash.as_str())].into_iter(),
        std::iter::empty(),
      ),
      SystemTime::now() - Duration::from_secs(10),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  tokio::time::sleep(Duration::from_millis(150)).await;
  watcher.close().await.expect("close watcher");

  let rec = recorder.0.lock().expect("recorder lock poisoned");
  assert!(
    rec.raw_deletes.is_empty(),
    "unexpected raw deletes for trailing-slash masked dirs: {:?}",
    rec.raw_deletes
  );
  assert!(
    rec.agg_deleted.is_empty(),
    "unexpected agg deletes for trailing-slash masked dirs: {:?}",
    rec.agg_deleted
  );
}

#[tokio::test]
async fn async_ignored_withdrawing_missing_mid_and_leaf_dir_keeps_only_root() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let skip = root.join("skip");
  let mid = skip.join("mid");
  let leaf = mid.join("leaf");
  fs::create_dir_all(&leaf).expect("create root/skip/mid/leaf");

  let skip_target = skip.clone();
  let ignored = FsWatcherIgnored::Function(Arc::new(move |candidate: String| {
    let is_skip = Path::new(&candidate) == skip_target;
    Box::pin(async move {
      tokio::task::yield_now().await;
      is_skip
    })
  }));

  let analyzer = DirectoryAnalyzer::with_options(ignored, false);
  let root_p = intern(&root);
  let mid_p = intern(&mid);
  let leaf_p = intern(&leaf);

  analyzer
    .update(
      (vec![], vec![]),
      (vec![root_p.clone(), leaf_p.clone()], vec![]),
      (vec![mid_p.clone()], vec![]),
    )
    .await
    .expect("register root, missing mid, and leaf");
  analyzer
    .update((vec![], vec![]), (vec![], vec![]), (vec![], vec![]))
    .await
    .expect("flush scans");

  analyzer
    .update(
      (vec![], vec![]),
      (vec![], vec![leaf_p]),
      (vec![], vec![mid_p]),
    )
    .await
    .expect("withdraw missing mid and leaf");

  let watched = analyzer.analyze();
  assert_eq!(
    watched.len(),
    1,
    "expected only root to remain watched, got: {watched:?}"
  );
  assert_eq!(
    watched[0].0, root_p,
    "expected root to remain watched, got: {watched:?}"
  );
}

#[tokio::test]
async fn deleting_explicit_subdir_under_missing_dir_emits_remove() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let parent = root.join("a");
  let child = parent.join("b");
  fs::create_dir_all(&child).expect("create root/a/b");

  let recorder = RecordingHandler::default();
  let watcher = FsWatcher::new(Default::default(), FsWatcherIgnored::None);

  watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (std::iter::once(intern(&child)), std::iter::empty()),
      (std::iter::once(intern(&parent)), std::iter::empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  fs::remove_dir(&child).expect("remove root/a/b");

  let child_str = child.as_str();
  let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  loop {
    let done = {
      let rec = recorder.0.lock().expect("recorder lock poisoned");
      rec.raw_deletes.iter().any(|p| p == child_str)
        && rec.agg_deleted.iter().any(|p| p == child_str)
    };
    if done {
      break;
    }
    assert!(
      tokio::time::Instant::now() < deadline,
      "timed out waiting for removal of explicit subdir {child_str} under MissingDir {parent}"
    );
    tokio::time::sleep(Duration::from_millis(25)).await;
  }

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn trailing_slash_missing_dir_receives_change_from_nested_file() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let out = root.join("out");
  let out_slash = format!("{out}/");
  let file = out.join("a.js");
  fs::create_dir(&out).expect("create root/out");

  let recorder = RecordingHandler::default();
  let watcher = FsWatcher::new(Default::default(), FsWatcherIgnored::None);

  watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (
        std::iter::once(InternedPath::from(out_slash.as_str())),
        std::iter::empty(),
      ),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  fs::write(&file, "export default 1;").expect("write a.js");

  let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  loop {
    let done = {
      let rec = recorder.0.lock().expect("recorder lock poisoned");
      rec.agg_changed.iter().any(|p| p == &out_slash)
    };
    if done {
      break;
    }
    assert!(
      tokio::time::Instant::now() < deadline,
      "timed out waiting for aggregated change on trailing-slash missing dir {out_slash}"
    );
    tokio::time::sleep(Duration::from_millis(25)).await;
  }

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn in_flight_initial_missing_is_deferred_until_async_watch_batch_done() {
  use std::sync::atomic::{AtomicUsize, Ordering};

  use tokio::sync::Notify;

  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let sub = root.join("sub");
  let keep = sub.join("keep.js");
  let gate = sub.join("gate.js");
  let absent = sub.join("x.js");
  fs::create_dir(&sub).expect("create sub");
  fs::write(&keep, "keep").expect("write keep.js");
  fs::write(&gate, "gate").expect("write gate.js");

  let gate_entered = Arc::new(Notify::new());
  let release_gate = Arc::new(Notify::new());
  let absent_calls = Arc::new(AtomicUsize::new(0));

  let gate_target = gate.clone();
  let absent_target = absent.clone();
  let gate_entered_cb = Arc::clone(&gate_entered);
  let release_gate_cb = Arc::clone(&release_gate);
  let absent_calls_cb = Arc::clone(&absent_calls);

  let ignored = FsWatcherIgnored::Function(Arc::new(move |candidate: String| {
    let is_gate = Path::new(&candidate) == gate_target;
    let is_absent = Path::new(&candidate) == absent_target;
    let gate_entered = Arc::clone(&gate_entered_cb);
    let release_gate = Arc::clone(&release_gate_cb);
    let call_idx = if is_absent {
      Some(absent_calls_cb.fetch_add(1, Ordering::AcqRel))
    } else {
      None
    };
    Box::pin(async move {
      if is_gate {
        gate_entered.notify_waiters();
        let _ = tokio::time::timeout(Duration::from_secs(2), release_gate.notified()).await;
      } else if call_idx == Some(0) {
        let release = Arc::clone(&release_gate);
        tokio::spawn(async move {
          tokio::time::sleep(Duration::from_millis(30)).await;
          release.notify_waiters();
        });
      } else if call_idx == Some(1) {
        tokio::time::sleep(Duration::from_millis(150)).await;
      }
      false
    })
  }));

  let recorder = RecordingHandler::default();
  let watcher = Arc::new(FsWatcher::new(Default::default(), ignored));

  let watcher_first = Arc::clone(&watcher);
  let rec_first = recorder.clone();
  let keep_p = intern(&keep);
  let first_watch = tokio::spawn(async move {
    watcher_first
      .watch(
        (std::iter::once(keep_p), std::iter::empty()),
        (std::iter::empty(), std::iter::empty()),
        (std::iter::empty(), std::iter::empty()),
        SystemTime::now(),
        Box::new(rec_first.clone()),
        Box::new(rec_first),
      )
      .await;
  });

  tokio::time::timeout(Duration::from_secs(5), gate_entered.notified())
    .await
    .expect("initial scan should enter gate.js");

  watcher
    .watch(
      (std::iter::once(intern(&absent)), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::once(intern(&absent)), std::iter::empty()),
      SystemTime::now() - Duration::from_secs(10),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  first_watch.await.expect("first watch task failed");
  tokio::time::sleep(Duration::from_millis(150)).await;
  watcher.close().await.expect("close watcher");

  let rec = recorder.0.lock().expect("recorder lock poisoned");
  let absent_str = absent.as_str();
  assert!(
    !rec.raw_deletes.iter().any(|p| p == absent_str),
    "unexpected raw delete for {absent_str}: {:?}",
    rec.raw_deletes
  );
  assert!(
    !rec.agg_deleted.iter().any(|p| p == absent_str),
    "unexpected aggregated delete for {absent_str}: {:?}",
    rec.agg_deleted
  );
}
