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
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, FsWatcherOptions, TimeInfoEntry,
};
use tokio::time::sleep;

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
