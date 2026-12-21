#[allow(dead_code)]
mod accuracy;

use std::{
  fs,
  sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
  },
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, FsWatcherOptions, TimeInfoEntry,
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

#[derive(Debug, Clone, Default)]
struct RecordedEvents {
  raw_order: Vec<(String, RecordedRawKind)>,
  agg_changed: Vec<String>,
  agg_deleted: Vec<String>,
}

#[derive(Clone, Default)]
struct RecordingHandler(Arc<Mutex<RecordedEvents>>);

impl RecordingHandler {
  fn clear(&self) {
    let mut rec = self.0.lock().expect("recorder lock poisoned");
    rec.raw_order.clear();
    rec.agg_changed.clear();
    rec.agg_deleted.clear();
  }

  fn snapshot(&self) -> RecordedEvents {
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
    self
      .0
      .lock()
      .expect("recorder lock poisoned")
      .raw_order
      .push((path, RecordedRawKind::Change));
    Ok(())
  }

  fn on_delete(&self, path: String) -> rspack_error::Result<()> {
    self
      .0
      .lock()
      .expect("recorder lock poisoned")
      .raw_order
      .push((path, RecordedRawKind::Remove));
    Ok(())
  }

  fn on_context_remove(&self, path: String) -> rspack_error::Result<()> {
    self
      .0
      .lock()
      .expect("recorder lock poisoned")
      .raw_order
      .push((path, RecordedRawKind::ContextRemove));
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
async fn replacing_nested_dir_kept_alive_by_subscription_never_ends_with_stale_context_remove() {
  rspack_watcher::testing::setup_test_fs_accuracy();

  for watch_child_dir in [true, false] {
    let tmp = tempfile::tempdir().expect("create tempdir");
    let root = tmp
      .path()
      .canonicalize()
      .expect("canonicalize tempdir")
      .assert_utf8();
    let src = root.join("src");
    let target = src.join("config");
    let leaf = target.join("leaf");
    let stage = root.join("stage");
    let marker = root.join("ready");

    fs::create_dir_all(&target).expect("create src/config");
    fs::create_dir(&stage).expect("create stage dir");
    fs::write(&marker, "0").expect("write ready");
    set_aged(&marker);
    set_aged(&target);
    set_aged(&stage);
    set_aged(&src);

    let recorder = RecordingHandler::default();
    let watcher = FsWatcher::new(
      FsWatcherOptions {
        aggregate_timeout: Some(120),
        ..Default::default()
      },
      FsWatcherIgnored::None,
    );

    let mut dirs = vec![intern(&src)];
    if watch_child_dir {
      dirs.push(intern(&target));
    }
    let missing = (!watch_child_dir)
      .then(|| intern(&leaf))
      .into_iter()
      .collect::<Vec<_>>();

    watcher
      .watch(
        (std::iter::once(intern(&marker)), std::iter::empty()),
        (dirs.into_iter(), std::iter::empty()),
        (missing.into_iter(), std::iter::empty()),
        SystemTime::now(),
        Box::new(recorder.clone()),
        Box::new(recorder.clone()),
      )
      .await;

    // Allow initial directory birthtime aggregates to flush before triggering the replacement.
    sleep(Duration::from_millis(400)).await;
    wait_until(
      || {
        let (changed, deleted) = watcher.peek_aggregated();
        changed.is_empty() && deleted.is_empty()
      },
      "initial aggregate to settle",
    )
    .await;
    recorder.clear();

    fs::remove_dir(&target).expect("remove config dir");
    fs::rename(&stage, &target).expect("rename aged stage dir into config");

    let src_str = src.as_str();
    let target_str = target.as_str();
    let leaf_str = leaf.as_str();
    wait_until(
      || {
        let rec = recorder.0.lock().expect("recorder lock poisoned");
        let saw_src = rec.agg_changed.iter().any(|p| p == src_str);
        let saw_target = !watch_child_dir
          || rec.agg_changed.iter().any(|p| p == target_str)
          || rec.agg_deleted.iter().any(|p| p == target_str);
        saw_src && saw_target
      },
      "nested dir replacement aggregated event",
    )
    .await;
    // Wait briefly for any trailing callbacks from the same replacement burst.
    sleep(Duration::from_millis(250)).await;

    let snap = recorder.snapshot();
    assert!(
      snap.agg_changed.iter().any(|p| p == src_str)
        && !snap.agg_deleted.iter().any(|p| p == target_str),
      "watch_child_dir={watch_child_dir}: expected src changed and target not deleted, got {snap:?}"
    );
    if watch_child_dir {
      assert!(
        snap.agg_changed.iter().any(|p| p == target_str),
        "watch_child_dir=true: expected target aggregated as changed, got {snap:?}"
      );
    }

    let target_raw: Vec<RecordedRawKind> = snap
      .raw_order
      .iter()
      .filter(|(p, _)| p == target_str)
      .map(|(_, kind)| *kind)
      .collect();
    assert!(
      target_raw.is_empty() || target_raw.last() == Some(&RecordedRawKind::Change),
      "watch_child_dir={watch_child_dir}: replacement must not end with stale remove/context-remove, got {target_raw:?}"
    );

    let (files, dirs_snap) = watcher.collect_time_info_entries();
    assert!(
      matches!(
        files
          .iter()
          .rev()
          .find(|(p, _)| p == target_str)
          .map(|(_, e)| e),
        Some(TimeInfoEntry::ExistenceOnlyTimeEntry)
      ),
      "watch_child_dir={watch_child_dir}: expected target present in file snapshot, got {files:?}"
    );
    assert!(
      matches!(
        dirs_snap
          .iter()
          .rev()
          .find(|(p, _)| p == target_str)
          .map(|(_, e)| e),
        Some(TimeInfoEntry::OnlySafeTimeEntry { .. })
      ),
      "watch_child_dir={watch_child_dir}: expected target present in dir snapshot, got {dirs_snap:?}"
    );

    // Subsequent child file creation inside the replaced directory must still be observed.
    recorder.clear();
    fs::write(&leaf, "edit").expect("create leaf inside replaced dir");
    wait_until(
      || {
        let rec = recorder.0.lock().expect("recorder lock poisoned");
        rec.agg_changed.iter().any(|p| p == src_str)
          && (watch_child_dir || rec.agg_changed.iter().any(|p| p == leaf_str))
      },
      "child file creation inside replaced dir",
    )
    .await;

    watcher.close().await.expect("close watcher");
  }
}

#[tokio::test]
async fn moving_directory_with_aged_files_into_watched_dir_reports_nested_files_without_duplicate_dir_notice()
 {
  rspack_watcher::testing::setup_test_fs_accuracy();

  for replace_existing in [false, true] {
    let tmp = tempfile::tempdir().expect("create tempdir");
    let root = tmp
      .path()
      .canonicalize()
      .expect("canonicalize tempdir")
      .assert_utf8();
    let src = root.join("src");
    let config = src.join("config");
    let leaf = config.join("leaf.js");
    let sub = config.join("sub");
    let deep = sub.join("deep.js");
    let stage = root.join("stage");
    let stage_sub = stage.join("sub");
    let stage_leaf = stage.join("leaf.js");
    let stage_deep = stage_sub.join("deep.js");

    fs::create_dir(&src).expect("create src");
    if replace_existing {
      fs::create_dir(&config).expect("create existing config dir");
      set_aged(&config);
    }
    fs::create_dir_all(&stage_sub).expect("create stage/sub");
    fs::write(&stage_leaf, "export default 1").expect("write stage/leaf.js");
    fs::write(&stage_deep, "export default 2").expect("write stage/sub/deep.js");
    set_aged(&stage_leaf);
    set_aged(&stage_deep);
    set_aged(&stage_sub);
    set_aged(&stage);
    set_aged(&src);

    let recorder = RecordingHandler::default();
    let watcher = FsWatcher::new(
      FsWatcherOptions {
        aggregate_timeout: Some(120),
        ..Default::default()
      },
      FsWatcherIgnored::None,
    );
    watcher
      .watch(
        (std::iter::empty(), std::iter::empty()),
        (std::iter::once(intern(&src)), std::iter::empty()),
        (std::iter::empty(), std::iter::empty()),
        SystemTime::now(),
        Box::new(recorder.clone()),
        Box::new(recorder.clone()),
      )
      .await;

    sleep(Duration::from_millis(400)).await;
    wait_until(
      || {
        let (changed, deleted) = watcher.peek_aggregated();
        changed.is_empty() && deleted.is_empty()
      },
      "initial aggregate to settle",
    )
    .await;
    recorder.clear();

    if replace_existing {
      fs::remove_dir(&config).expect("remove existing config dir");
    }
    fs::rename(&stage, &config).expect("move aged stage directory into src/config");

    let src_str = src.as_str();
    let config_str = config.as_str();
    let sub_str = sub.as_str();
    let leaf_str = leaf.as_str();
    let deep_str = deep.as_str();

    wait_until(
      || {
        let rec = recorder.0.lock().expect("recorder lock poisoned");
        let saw_leaf = rec
          .raw_order
          .iter()
          .any(|(p, k)| p == leaf_str && *k == RecordedRawKind::Change);
        let saw_deep = rec
          .raw_order
          .iter()
          .any(|(p, k)| p == deep_str && *k == RecordedRawKind::Change);
        saw_leaf && saw_deep && rec.agg_changed.iter().any(|p| p == src_str)
      },
      "raw change events for aged files inside moved-in directory",
    )
    .await;
    sleep(Duration::from_millis(200)).await;

    let snap = recorder.snapshot();
    assert!(
      snap.agg_changed.iter().any(|p| p == src_str)
        && !snap.agg_deleted.iter().any(|p| p == src_str),
      "replace_existing={replace_existing}: expected src changed, got {snap:?}"
    );
    if !replace_existing {
      let config_changes = snap
        .raw_order
        .iter()
        .filter(|(p, k)| p == config_str && *k == RecordedRawKind::Change)
        .count();
      let sub_changes = snap
        .raw_order
        .iter()
        .filter(|(p, k)| p == sub_str && *k == RecordedRawKind::Change)
        .count();
      assert_eq!(
        config_changes, 1,
        "fresh move-in must not emit duplicate Change for config dir, got {:?}",
        snap.raw_order
      );
      assert_eq!(
        sub_changes, 1,
        "fresh move-in must not emit duplicate Change for nested sub dir, got {:?}",
        snap.raw_order
      );
    }

    let (files, _) = watcher.collect_time_info_entries();
    assert!(
      matches!(
        files
          .iter()
          .rev()
          .find(|(p, _)| p == leaf_str)
          .map(|(_, e)| e),
        Some(TimeInfoEntry::Entry { .. })
      ),
      "replace_existing={replace_existing}: snapshot must include leaf.js, got {files:?}"
    );

    // Editing the moved-in file afterwards must also trigger notifications.
    recorder.clear();
    fs::write(&leaf, "export default 3").expect("edit moved-in leaf.js");
    wait_until(
      || {
        let rec = recorder.0.lock().expect("recorder lock poisoned");
        rec
          .raw_order
          .iter()
          .any(|(p, k)| p == leaf_str && *k == RecordedRawKind::Change)
          && rec.agg_changed.iter().any(|p| p == src_str)
      },
      "subsequent edit of moved-in leaf.js",
    )
    .await;

    watcher.close().await.expect("close watcher");
  }
}

#[tokio::test]
async fn moving_directory_pre_scanned_by_file_watch_reports_files_and_subdirs() {
  rspack_watcher::testing::setup_test_fs_accuracy();

  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let src = root.join("src");
  let config = src.join("config");
  let leaf = config.join("leaf.js");
  let sub = config.join("sub");
  let deep = sub.join("deep.js");
  let stage = root.join("stage");
  let stage_sub = stage.join("sub");
  let stage_leaf = stage.join("leaf.js");
  let stage_deep = stage_sub.join("deep.js");

  fs::create_dir(&src).expect("create src");
  fs::create_dir_all(&stage_sub).expect("create stage/sub");
  fs::write(&stage_leaf, "old").expect("write stage/leaf.js");
  fs::write(&stage_deep, "old").expect("write stage/sub/deep.js");
  for p in [&stage_leaf, &stage_deep, &stage_sub, &stage, &src] {
    set_aged(p);
  }

  let entered = Arc::new(Notify::new());
  let release = Arc::new(Notify::new());
  let entered_cb = Arc::clone(&entered);
  let release_cb = Arc::clone(&release);
  let seen = AtomicBool::new(false);
  let ignored = FsWatcherIgnored::Function(Arc::new(move |p: String| {
    let block = Path::new(&p).ends_with("config") && !seen.swap(true, Ordering::SeqCst);
    let entered = Arc::clone(&entered_cb);
    let release = Arc::clone(&release_cb);
    Box::pin(async move {
      if block {
        entered.notify_one();
        release.notified().await;
      }
      false
    })
  }));

  let recorder = RecordingHandler::default();
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(120),
      ..Default::default()
    },
    ignored,
  );
  watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (std::iter::once(intern(&src)), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  sleep(Duration::from_millis(300)).await;
  recorder.clear();

  fs::rename(&stage, &config).expect("move stage into src/config");
  tokio::time::timeout(Duration::from_secs(5), entered.notified())
    .await
    .expect("src watcher should reach ignored gate for moved-in config");

  // Pre-scan `config` via a file watch before `src` finishes attaching `config`.
  watcher
    .watch(
      (std::iter::once(intern(&leaf)), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  release.notify_one();

  let src_str = src.as_str();
  let config_str = config.as_str();
  let leaf_str = leaf.as_str();
  let sub_str = sub.as_str();
  let deep_str = deep.as_str();
  wait_until(
    || {
      let rec = recorder.0.lock().expect("recorder lock poisoned");
      let has = |target: &str| {
        rec
          .raw_order
          .iter()
          .any(|(p, k)| p == target && *k == RecordedRawKind::Change)
      };
      has(config_str)
        && has(leaf_str)
        && has(sub_str)
        && has(deep_str)
        && rec.agg_changed.iter().any(|p| p == src_str)
    },
    "raw change notifications for config, leaf.js, sub, and sub/deep.js",
  )
  .await;

  watcher.close().await.expect("close watcher");
}
