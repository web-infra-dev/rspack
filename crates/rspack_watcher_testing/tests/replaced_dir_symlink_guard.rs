#![cfg(unix)]

use std::{
  fs,
  iter::{empty, once},
  os::unix::fs::symlink,
  sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
  },
  time::{Duration, SystemTime},
};

use notify::{Event, EventKind, event::RemoveKind};
use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsEventKind, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
  TimeInfoEntries, TimeInfoEntry,
  testing::{DirectoryAnalyzer, dir_symlink_guard_state, setup_test_fs_accuracy},
};
use tokio::{
  sync::{Notify, RwLock},
  time::{Instant, sleep, timeout},
};

fn intern(path: impl AsRef<Path>) -> InternedPath {
  InternedPath::from(path.as_ref())
}

#[derive(Clone, Default)]
struct RecorderState {
  agg_changed: Vec<String>,
  agg_deleted: Vec<String>,
  raw_changed: Vec<String>,
  raw_deleted: Vec<String>,
}

#[derive(Clone, Default)]
struct BatchRecorder(Arc<Mutex<RecorderState>>);

impl BatchRecorder {
  fn clear(&self) {
    let mut guard = self.0.lock().expect("recorder lock poisoned");
    guard.agg_changed.clear();
    guard.agg_deleted.clear();
    guard.raw_changed.clear();
    guard.raw_deleted.clear();
  }

  fn has_changed(&self, path: &Path) -> bool {
    self.agg_changed_count(path) > 0
  }

  fn agg_changed_count(&self, path: &Path) -> usize {
    self
      .0
      .lock()
      .expect("recorder lock poisoned")
      .agg_changed
      .iter()
      .filter(|entry| Path::new(entry) == path)
      .count()
  }

  fn has_deleted(&self, path: &Path) -> bool {
    self
      .0
      .lock()
      .expect("recorder lock poisoned")
      .agg_deleted
      .iter()
      .any(|entry| Path::new(entry) == path)
  }

  fn has_raw_changed(&self, path: &Path) -> bool {
    self
      .0
      .lock()
      .expect("recorder lock poisoned")
      .raw_changed
      .iter()
      .any(|entry| Path::new(entry) == path)
  }

  fn has_raw_deleted(&self, path: &Path) -> bool {
    self
      .0
      .lock()
      .expect("recorder lock poisoned")
      .raw_deleted
      .iter()
      .any(|entry| Path::new(entry) == path)
  }
}

impl EventAggregateHandler for BatchRecorder {
  fn on_event_handle(&self, changed: FxHashSet<String>, deleted: FxHashSet<String>) {
    let mut guard = self.0.lock().expect("recorder lock poisoned");
    guard.agg_changed.extend(changed);
    guard.agg_deleted.extend(deleted);
  }

  fn on_error(&self, error: rspack_error::Error) {
    panic!("unexpected watcher error: {error}");
  }
}

impl EventHandler for BatchRecorder {
  fn on_change(&self, path: String) -> rspack_error::Result<()> {
    self
      .0
      .lock()
      .expect("recorder lock poisoned")
      .raw_changed
      .push(path);
    Ok(())
  }

  fn on_delete(&self, path: String) -> rspack_error::Result<()> {
    self
      .0
      .lock()
      .expect("recorder lock poisoned")
      .raw_deleted
      .push(path);
    Ok(())
  }
}

async fn wait_until(mut predicate: impl FnMut() -> bool, label: &str) {
  let deadline = Instant::now() + Duration::from_secs(5);
  while !predicate() {
    assert!(Instant::now() < deadline, "timed out waiting for {label}");
    sleep(Duration::from_millis(20)).await;
  }
}

fn snapshot_entry(entries: &TimeInfoEntries, path: &Path) -> Option<TimeInfoEntry> {
  entries
    .iter()
    .rev()
    .find(|(name, _)| Path::new(name) == path)
    .map(|(_, entry)| entry.clone())
}

fn is_present(entries: &TimeInfoEntries, path: &Path) -> bool {
  matches!(
    snapshot_entry(entries, path),
    Some(entry) if !matches!(entry, TimeInfoEntry::Null)
  )
}

fn gated_ignored(
  target_path: &Path,
) -> (FsWatcherIgnored, Arc<AtomicBool>, Arc<Notify>, Arc<Notify>) {
  let entered = Arc::new(Notify::new());
  let release = Arc::new(Notify::new());
  let armed = Arc::new(AtomicBool::new(false));
  let hit = Arc::new(AtomicBool::new(false));
  let target = target_path.to_string();
  let ignored = FsWatcherIgnored::Function(Arc::new({
    let (entered, release, armed) = (
      Arc::clone(&entered),
      Arc::clone(&release),
      Arc::clone(&armed),
    );
    move |path: String| {
      let hold =
        path == target && armed.load(Ordering::SeqCst) && !hit.swap(true, Ordering::SeqCst);
      let (entered, release) = (Arc::clone(&entered), Arc::clone(&release));
      Box::pin(async move {
        if hold {
          entered.notify_one();
          release.notified().await;
        }
        false
      })
    }
  }));
  (ignored, armed, entered, release)
}

#[tokio::test]
async fn real_dir_replaced_with_symlink_attaches_parent_guard_and_reports_unlink() {
  setup_test_fs_accuracy();

  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let ctx = root.join("parent/ctx");
  let target = root.join("external_target");
  let old = root.join("ctx.old");
  let sub_old = ctx.join("sub/old.js");
  let sub_new = ctx.join("sub/new.js");

  fs::create_dir_all(ctx.join("sub")).expect("create ctx/sub");
  fs::write(&sub_old, "orig").expect("write sub/old.js");
  fs::create_dir_all(target.join("sub")).expect("create target/sub");
  fs::write(target.join("sub/new.js"), "target").expect("write target/sub/new.js");

  let (ignored, gate_armed, entered, release) = gated_ignored(&ctx);
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(100),
      follow_symlinks: false,
      ..Default::default()
    },
    ignored,
  );
  let recorder = BatchRecorder::default();
  watcher
    .watch(
      (empty(), empty()),
      (once(intern(&ctx)), empty()),
      (empty(), empty()),
      SystemTime::now() + Duration::from_secs(60),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  assert_eq!(
    dir_symlink_guard_state(&watcher, &intern(&ctx)),
    Some((false, false))
  );
  assert!(is_present(&watcher.collect_time_info_entries().0, &sub_old));

  // Hold `DirSelfRemoved` until the symlink is on disk to exercise the in-place replacement branch.
  gate_armed.store(true, Ordering::SeqCst);
  fs::rename(&ctx, &old).expect("move ctx away");
  timeout(Duration::from_secs(5), entered.notified())
    .await
    .expect("DirSelfRemoved gate must fire");
  symlink(&target, &ctx).expect("replace ctx with symlink");
  release.notify_one();

  wait_until(
    || {
      let (files, _) = watcher.collect_time_info_entries();
      dir_symlink_guard_state(&watcher, &intern(&ctx)) == Some((true, true))
        && is_present(&files, &sub_new)
        && !is_present(&files, &sub_old)
    },
    "replaced symlink dir to attach ParentGuard and rescan sub/new.js",
  )
  .await;

  sleep(Duration::from_millis(250)).await;
  recorder.clear();

  // Edits inside the new symlinked subdir must notify; edits to the moved-away dir stay quiet.
  fs::write(&sub_new, "edited-new").expect("edit sub/new.js");
  wait_until(
    || recorder.has_changed(&ctx),
    "edit in symlinked sub/new.js",
  )
  .await;
  sleep(Duration::from_millis(250)).await;
  recorder.clear();

  fs::write(old.join("sub/old.js"), "edited-old").expect("edit moved-away old.js");
  sleep(Duration::from_millis(350)).await;
  assert!(
    !recorder.has_changed(&ctx),
    "moved-away directory must no longer trigger changes on ctx"
  );

  // Delete only the symlink while `target` remains intact.
  fs::remove_file(&ctx).expect("unlink symlink ctx");
  wait_until(
    || recorder.has_deleted(&ctx),
    "removal callback after unlinking replaced directory symlink",
  )
  .await;
  assert_eq!(
    snapshot_entry(&watcher.collect_time_info_entries().1, &ctx),
    Some(TimeInfoEntry::Null)
  );

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn symlink_dir_replaced_with_real_dir_releases_parent_guard() {
  setup_test_fs_accuracy();

  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let parent = root.join("parent");
  let ctx = parent.join("ctx");
  let target = root.join("old");
  let staged = root.join("stage");
  let sub_old = ctx.join("sub/old.js");
  let sub_new = ctx.join("sub/new.js");

  fs::create_dir_all(&parent).expect("create parent");
  fs::create_dir_all(target.join("sub")).expect("create old/sub");
  fs::write(target.join("sub/old.js"), "old").expect("write old/sub/old.js");
  fs::create_dir_all(staged.join("sub")).expect("create stage/sub");
  fs::write(staged.join("sub/new.js"), "new").expect("write stage/sub/new.js");
  symlink(&target, &ctx).expect("create symlink ctx");

  let gate = Arc::new(RwLock::new(()));
  let ignored = FsWatcherIgnored::Function(Arc::new({
    let gate = Arc::clone(&gate);
    move |_| {
      let gate = Arc::clone(&gate);
      Box::pin(async move {
        let _read = gate.read().await;
        false
      })
    }
  }));

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(50),
      follow_symlinks: false,
      ..Default::default()
    },
    ignored,
  );
  let recorder = BatchRecorder::default();
  watcher
    .watch(
      (empty(), empty()),
      (once(intern(&ctx)), empty()),
      (empty(), empty()),
      SystemTime::now() + Duration::from_secs(60),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  assert_eq!(
    dir_symlink_guard_state(&watcher, &intern(&ctx)),
    Some((true, true))
  );
  assert!(is_present(&watcher.collect_time_info_entries().0, &sub_old));

  // Let both parent and self removal handlers observe the completed replacement.
  let held = gate.write().await;
  fs::remove_file(&ctx).expect("unlink symlink ctx");
  fs::rename(&staged, &ctx).expect("move staged real dir into ctx");
  sleep(Duration::from_millis(100)).await;
  drop(held);

  wait_until(
    || {
      let (files, _) = watcher.collect_time_info_entries();
      dir_symlink_guard_state(&watcher, &intern(&ctx)) == Some((false, false))
        && recorder.has_changed(&ctx)
        && is_present(&files, &sub_new)
        && !is_present(&files, &sub_old)
    },
    "symlink dir replaced with real dir to release ParentGuard and rescan sub/new.js",
  )
  .await;

  sleep(Duration::from_millis(250)).await;
  recorder.clear();
  fs::write(&sub_new, "v2").expect("edit sub/new.js");
  wait_until(|| recorder.has_changed(&ctx), "edit in new sub/new.js").await;

  sleep(Duration::from_millis(250)).await;
  recorder.clear();
  fs::write(target.join("sub/old.js"), "v2").expect("edit former target sub/old.js");
  sleep(Duration::from_millis(350)).await;
  assert!(
    !recorder.has_changed(&ctx),
    "former symlink target must no longer trigger changes on ctx"
  );

  fs::remove_dir_all(&ctx).expect("remove real dir ctx");
  wait_until(|| recorder.has_deleted(&ctx), "delete new real dir").await;
  assert_eq!(
    snapshot_entry(&watcher.collect_time_info_entries().1, &ctx),
    Some(TimeInfoEntry::Null)
  );

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn replaced_dir_refreshes_explicitly_watched_descendant_dir() {
  setup_test_fs_accuracy();

  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let ctx = root.join("parent/ctx");
  let sub = ctx.join("sub");
  let target = root.join("old");
  let staged = root.join("stage");
  let sub_old = sub.join("old.js");
  let sub_new = sub.join("new.js");

  fs::create_dir_all(ctx.parent().expect("parent")).expect("create parent");
  fs::create_dir_all(target.join("sub")).expect("create old/sub");
  fs::write(target.join("sub/old.js"), "old").expect("write old/sub/old.js");
  fs::create_dir_all(staged.join("sub")).expect("create stage/sub");
  fs::write(staged.join("sub/new.js"), "new").expect("write stage/sub/new.js");
  symlink(&target, &ctx).expect("create symlink ctx");

  let gate = Arc::new(RwLock::new(()));
  let ignored = FsWatcherIgnored::Function(Arc::new({
    let gate = Arc::clone(&gate);
    move |_| {
      let gate = Arc::clone(&gate);
      Box::pin(async move {
        let _read = gate.read().await;
        false
      })
    }
  }));

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(50),
      follow_symlinks: false,
      ..Default::default()
    },
    ignored,
  );
  let recorder = BatchRecorder::default();
  watcher
    .watch(
      (empty(), empty()),
      ([intern(&ctx), intern(&sub)].into_iter(), empty()),
      (empty(), empty()),
      SystemTime::now() + Duration::from_secs(60),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  assert!(is_present(&watcher.collect_time_info_entries().0, &sub_old));

  let held = gate.write().await;
  fs::remove_file(&ctx).expect("unlink symlink ctx");
  fs::rename(&staged, &ctx).expect("move staged real dir into ctx");
  sleep(Duration::from_millis(100)).await;
  drop(held);

  wait_until(
    || {
      let (files, _) = watcher.collect_time_info_entries();
      dir_symlink_guard_state(&watcher, &intern(&ctx)) == Some((false, false))
        && is_present(&files, &sub_new)
        && !is_present(&files, &sub_old)
    },
    "explicitly watched descendant sub refreshed after ctx replacement",
  )
  .await;

  sleep(Duration::from_millis(250)).await;
  recorder.clear();
  fs::write(&sub_new, "v2").expect("edit sub/new.js");
  wait_until(
    || recorder.has_changed(&sub) && recorder.has_changed(&ctx),
    "edit in explicitly watched sub/new.js",
  )
  .await;

  sleep(Duration::from_millis(250)).await;
  recorder.clear();
  fs::write(target.join("sub/old.js"), "v2").expect("edit former target sub/old.js");
  sleep(Duration::from_millis(350)).await;
  assert!(
    !recorder.has_changed(&sub) && !recorder.has_changed(&ctx),
    "former target must stay quiet for explicitly watched descendant"
  );

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn parent_explicit_remove_recovers_dir_replaced_with_symlink() {
  setup_test_fs_accuracy();

  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let parent = root.join("parent");
  let sibling = parent.join("sibling.js");
  let ctx = parent.join("ctx");
  let target = root.join("external_target");
  let old = root.join("ctx.old");

  fs::create_dir_all(&ctx).expect("create ctx");
  fs::write(&sibling, "sibling").expect("write sibling");
  fs::create_dir_all(&target).expect("create target");

  let mut analyzer = DirectoryAnalyzer::with_follow_symlinks(false);
  analyzer
    .update(
      (vec![intern(&sibling)], Vec::new()),
      (vec![intern(&ctx)], Vec::new()),
      Default::default(),
    )
    .await
    .expect("watch sibling and ctx");
  analyzer.scan(SystemTime::now() + Duration::from_secs(60));
  wait_until(
    || snapshot_entry(&analyzer.collect_time_info_entries().0, &sibling).is_some(),
    "initial scans completed",
  )
  .await;

  fs::rename(&ctx, &old).expect("move ctx away");
  symlink(&target, &ctx).expect("replace ctx with symlink");
  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(ctx.as_std_path().to_path_buf()),
  );

  wait_until(
    || {
      analyzer.dir_symlink_guard_state(&intern(&ctx)) == Some((true, true))
        && matches!(
          snapshot_entry(&analyzer.collect_time_info_entries().1, &ctx),
          Some(TimeInfoEntry::OnlySafeTimeEntry { .. })
        )
    },
    "ctx recovered as existing symlink dir with ParentGuard",
  )
  .await;

  while timeout(Duration::from_millis(50), analyzer.next_events())
    .await
    .is_ok()
  {}
  fs::remove_file(&ctx).expect("unlink symlink ctx");
  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::File)).add_path(ctx.as_std_path().to_path_buf()),
  );

  let deadline = Instant::now() + Duration::from_secs(5);
  loop {
    let remaining = deadline.saturating_duration_since(Instant::now());
    let events = timeout(remaining, analyzer.next_events())
      .await
      .expect("symlink removal event");
    if events
      .iter()
      .any(|(path, kind)| *path == intern(&ctx) && *kind == FsEventKind::Remove)
    {
      break;
    }
  }
  assert_eq!(
    snapshot_entry(&analyzer.collect_time_info_entries().1, &ctx),
    Some(TimeInfoEntry::Null)
  );
}

#[tokio::test]
async fn empty_symlink_dir_replaced_with_empty_real_dir_notifies_and_advances_safe_time() {
  setup_test_fs_accuracy();

  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let parent = root.join("parent");
  let ctx = parent.join("ctx");
  let old = root.join("old");
  let staged = root.join("staged");

  fs::create_dir_all(&parent).expect("create parent");
  fs::create_dir(&old).expect("create old");
  fs::create_dir(&staged).expect("create staged");
  for dir in [&old, &staged] {
    fs::File::open(dir)
      .expect("open dir")
      .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(123))
      .expect("set aged mtime");
  }
  symlink(&old, &ctx).expect("create symlink ctx");

  let gate = Arc::new(RwLock::new(()));
  let ignored = FsWatcherIgnored::Function(Arc::new({
    let gate = Arc::clone(&gate);
    move |_| {
      let gate = Arc::clone(&gate);
      Box::pin(async move {
        let _read = gate.read().await;
        false
      })
    }
  }));

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(50),
      follow_symlinks: false,
      ..Default::default()
    },
    ignored,
  );
  let recorder = BatchRecorder::default();
  watcher
    .watch(
      (empty(), empty()),
      (once(intern(&ctx)), empty()),
      (empty(), empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  sleep(Duration::from_millis(300)).await;
  let before_safe_time = match snapshot_entry(&watcher.collect_time_info_entries().1, &ctx) {
    Some(TimeInfoEntry::OnlySafeTimeEntry { safe_time }) => safe_time,
    other => panic!("expected OnlySafeTimeEntry before swap, got {other:?}"),
  };
  assert_eq!(
    dir_symlink_guard_state(&watcher, &intern(&ctx)),
    Some((true, true))
  );
  recorder.clear();

  let held = gate.write().await;
  fs::remove_file(&ctx).expect("unlink symlink ctx");
  fs::rename(&staged, &ctx).expect("move empty real dir into ctx");
  sleep(Duration::from_millis(100)).await;
  drop(held);

  wait_until(
    || {
      recorder.has_changed(&ctx)
        && dir_symlink_guard_state(&watcher, &intern(&ctx)) == Some((false, false))
    },
    "empty symlink dir swap to notify ctx and release ParentGuard",
  )
  .await;

  if cfg!(target_os = "linux") {
    assert!(
      recorder.has_raw_deleted(&ctx) && recorder.has_raw_changed(&ctx),
      "expected raw remove + change for empty swap on Linux"
    );
  }
  let after_safe_time = match snapshot_entry(&watcher.collect_time_info_entries().1, &ctx) {
    Some(TimeInfoEntry::OnlySafeTimeEntry { safe_time }) => safe_time,
    other => panic!("expected OnlySafeTimeEntry after swap, got {other:?}"),
  };
  assert!(
    after_safe_time > before_safe_time,
    "expected safe_time to advance on swap: before={before_safe_time}, after={after_safe_time}"
  );

  sleep(Duration::from_millis(250)).await;
  recorder.clear();
  fs::write(ctx.join("new.js"), "new").expect("write ctx/new.js");
  wait_until(|| recorder.has_changed(&ctx), "edit in ctx/new.js").await;

  sleep(Duration::from_millis(250)).await;
  recorder.clear();
  fs::write(old.join("former.js"), "old").expect("write old/former.js");
  sleep(Duration::from_millis(350)).await;
  assert!(
    !recorder.has_changed(&ctx),
    "former symlink target must stay quiet"
  );

  watcher
    .watch(
      (empty(), empty()),
      (empty(), once(intern(&ctx))),
      (empty(), empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;
  assert_eq!(watcher.index_sizes(), (0, 0));

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn late_dir_self_removed_does_not_reemit_recovered_subtree() {
  setup_test_fs_accuracy();

  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let parent = root.join("parent");
  let ctx = parent.join("ctx");
  let old = root.join("old");
  let staged = root.join("staged");
  let sub_dir = ctx.join("sub");
  let input_js = sub_dir.join("input.js");

  fs::create_dir_all(&parent).expect("create parent");
  fs::create_dir(&old).expect("create old");
  fs::create_dir_all(staged.join("sub")).expect("create staged/sub");
  fs::write(staged.join("sub/input.js"), "staged").expect("write staged/sub/input.js");
  fs::File::open(&old)
    .expect("open old")
    .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(123))
    .expect("age old");
  fs::File::open(&staged)
    .expect("open staged")
    .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(123))
    .expect("age staged");
  symlink(&old, &ctx).expect("create symlink ctx");

  let gate = Arc::new(RwLock::new(()));
  let armed = Arc::new(AtomicBool::new(false));
  let ctx_calls = Arc::new(AtomicUsize::new(0));
  let second_release = Arc::new(Notify::new());
  let ctx_str = ctx.to_string();
  let ignored = FsWatcherIgnored::Function(Arc::new({
    let (gate, armed, ctx_calls, second_release) = (
      Arc::clone(&gate),
      Arc::clone(&armed),
      Arc::clone(&ctx_calls),
      Arc::clone(&second_release),
    );
    move |path: String| {
      let hold_second = cfg!(target_os = "linux")
        && path == ctx_str
        && armed.load(Ordering::SeqCst)
        && ctx_calls.fetch_add(1, Ordering::SeqCst) == 1;
      let (gate, second_release) = (Arc::clone(&gate), Arc::clone(&second_release));
      Box::pin(async move {
        let _read = gate.read().await;
        if hold_second {
          second_release.notified().await;
        }
        false
      })
    }
  }));

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(50),
      follow_symlinks: false,
      ..Default::default()
    },
    ignored,
  );
  let recorder = BatchRecorder::default();
  watcher
    .watch(
      (empty(), empty()),
      (once(intern(&ctx)), empty()),
      (empty(), empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  sleep(Duration::from_millis(300)).await;
  recorder.clear();

  let held = gate.write().await;
  armed.store(true, Ordering::SeqCst);
  fs::remove_file(&ctx).expect("unlink symlink ctx");
  fs::rename(&staged, &ctx).expect("move staged real dir into ctx");
  sleep(Duration::from_millis(100)).await;
  drop(held);

  wait_until(
    || {
      let (files, _) = watcher.collect_time_info_entries();
      recorder.has_changed(&ctx) && is_present(&files, &input_js)
    },
    "first swap batch to recover ctx and sub/input.js",
  )
  .await;
  let safe_after_swap = match snapshot_entry(&watcher.collect_time_info_entries().1, &ctx) {
    Some(TimeInfoEntry::OnlySafeTimeEntry { safe_time }) => safe_time,
    other => panic!("expected OnlySafeTimeEntry after swap, got {other:?}"),
  };

  // Pause, drain aggregated events, and rearm watch without changing subscriptions.
  watcher.pause().expect("pause watcher");
  let _ = watcher.take_aggregated();
  watcher
    .watch(
      (empty(), empty()),
      (once(intern(&ctx)), empty()),
      (empty(), empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;
  sleep(Duration::from_millis(150)).await;
  recorder.clear();

  second_release.notify_waiters();
  wait_until(
    || dir_symlink_guard_state(&watcher, &intern(&ctx)) == Some((false, false)),
    "ParentGuard released after delayed callback completes",
  )
  .await;
  sleep(Duration::from_millis(250)).await;
  let state = recorder.0.lock().expect("recorder lock poisoned").clone();
  assert!(
    !recorder.has_changed(&ctx)
      && !recorder.has_raw_changed(&sub_dir)
      && !recorder.has_raw_changed(&input_js),
    "delayed self removal must not emit duplicate events after recovery: agg_changed={:?}, raw_changed={:?}, raw_deleted={:?}",
    state.agg_changed,
    state.raw_changed,
    state.raw_deleted
  );
  let safe_after_late = match snapshot_entry(&watcher.collect_time_info_entries().1, &ctx) {
    Some(TimeInfoEntry::OnlySafeTimeEntry { safe_time }) => safe_time,
    other => panic!("expected OnlySafeTimeEntry after release, got {other:?}"),
  };
  assert_eq!(
    safe_after_late, safe_after_swap,
    "safe_time must not advance again without filesystem changes"
  );

  fs::write(&input_js, "edited").expect("edit sub/input.js");
  wait_until(|| recorder.has_changed(&ctx), "real edit in sub/input.js").await;
  sleep(Duration::from_millis(200)).await;
  recorder.clear();
  fs::write(old.join("former.js"), "old").expect("write old/former.js");
  sleep(Duration::from_millis(300)).await;
  assert!(
    !recorder.has_changed(&ctx),
    "former symlink target must stay quiet"
  );

  watcher
    .watch(
      (empty(), empty()),
      (empty(), once(intern(&ctx))),
      (empty(), empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;
  assert_eq!(watcher.index_sizes(), (0, 0));
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn symlink_swap_with_same_named_empty_subdir_emits_single_batch() {
  setup_test_fs_accuracy();

  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let parent = root.join("parent");
  let ctx = parent.join("ctx");
  let old = root.join("old");
  let staged = root.join("staged");

  fs::create_dir_all(&parent).expect("create parent");
  fs::create_dir_all(old.join("sub")).expect("create old/sub");
  fs::create_dir_all(staged.join("sub")).expect("create staged/sub");
  for dir in [&old, &staged] {
    fs::File::open(dir)
      .expect("open dir")
      .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(123))
      .expect("age dir");
  }
  symlink(&old, &ctx).expect("create symlink ctx");

  let gate = Arc::new(RwLock::new(()));
  let armed = Arc::new(AtomicBool::new(false));
  let ctx_calls = Arc::new(AtomicUsize::new(0));
  let ctx_str = ctx.to_string();
  let ignored = FsWatcherIgnored::Function(Arc::new({
    let (gate, armed, ctx_calls) = (
      Arc::clone(&gate),
      Arc::clone(&armed),
      Arc::clone(&ctx_calls),
    );
    move |path: String| {
      let delay_first = path == ctx_str
        && armed.load(Ordering::SeqCst)
        && ctx_calls.fetch_add(1, Ordering::SeqCst) == 0;
      let gate = Arc::clone(&gate);
      Box::pin(async move {
        let _read = gate.read().await;
        if delay_first {
          sleep(Duration::from_millis(220)).await;
        }
        false
      })
    }
  }));

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(50),
      follow_symlinks: false,
      ..Default::default()
    },
    ignored,
  );
  let recorder = BatchRecorder::default();
  watcher
    .watch(
      (empty(), empty()),
      (once(intern(&ctx)), empty()),
      (empty(), empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  sleep(Duration::from_millis(350)).await;
  recorder.clear();

  let held = gate.write().await;
  armed.store(true, Ordering::SeqCst);
  fs::remove_file(&ctx).expect("unlink symlink ctx");
  fs::rename(&staged, &ctx).expect("move staged real dir into ctx");
  sleep(Duration::from_millis(100)).await;
  drop(held);

  wait_until(
    || {
      recorder.has_changed(&ctx)
        && dir_symlink_guard_state(&watcher, &intern(&ctx)) == Some((false, false))
    },
    "swap with same-named empty subdirs to notify once",
  )
  .await;
  sleep(Duration::from_millis(350)).await;
  if cfg!(target_os = "linux") {
    let state = recorder.0.lock().expect("recorder lock poisoned").clone();
    assert_eq!(
      recorder.agg_changed_count(&ctx),
      1,
      "expected exactly one aggregated batch for the swap: agg_changed={:?}, raw_changed={:?}, raw_deleted={:?}",
      state.agg_changed,
      state.raw_changed,
      state.raw_deleted
    );
  }

  recorder.clear();
  fs::write(ctx.join("sub/new.js"), "new").expect("write ctx/sub/new.js");
  wait_until(
    || recorder.has_changed(&ctx),
    "new file in replacement sub/",
  )
  .await;
  sleep(Duration::from_millis(200)).await;
  recorder.clear();
  fs::write(old.join("sub/former.js"), "old").expect("write old/sub/former.js");
  sleep(Duration::from_millis(300)).await;
  assert!(
    !recorder.has_changed(&ctx),
    "former symlink subdir must stay quiet"
  );

  watcher
    .watch(
      (empty(), empty()),
      (empty(), once(intern(&ctx))),
      (empty(), empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;
  assert_eq!(watcher.index_sizes(), (0, 0));
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn file_only_watch_under_replaced_dir_symlink_syncs_parent_guard_and_same_aged_mtime() {
  setup_test_fs_accuracy();

  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let ctx = root.join("parent/ctx");
  let file = ctx.join("a.js");
  let target = root.join("external_target");
  let target_file = target.join("a.js");
  let old = root.join("ctx.old");
  let aged = SystemTime::UNIX_EPOCH + Duration::from_secs(123);

  fs::create_dir_all(&ctx).expect("create ctx");
  fs::write(&file, "old-content").expect("write ctx/a.js");
  fs::create_dir_all(&target).expect("create target");
  fs::write(&target_file, "new-content").expect("write target/a.js");
  for p in [&file, &target_file] {
    fs::File::open(p)
      .expect("open file")
      .set_modified(aged)
      .expect("set aged mtime");
  }

  let (ignored, gate_armed, entered, release) = gated_ignored(&ctx);
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(50),
      follow_symlinks: false,
      ..Default::default()
    },
    ignored,
  );
  let recorder = BatchRecorder::default();
  watcher
    .watch(
      (once(intern(&file)), empty()),
      (empty(), empty()),
      (empty(), empty()),
      SystemTime::now() + Duration::from_secs(60),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  assert_eq!(
    dir_symlink_guard_state(&watcher, &intern(&ctx)),
    Some((false, false))
  );
  sleep(Duration::from_millis(200)).await;
  recorder.clear();

  gate_armed.store(true, Ordering::SeqCst);
  fs::rename(&ctx, &old).expect("move ctx away");
  timeout(Duration::from_secs(5), entered.notified())
    .await
    .expect("DirSelfRemoved gate must fire");
  symlink(&target, &ctx).expect("replace ctx with symlink");
  release.notify_one();

  wait_until(
    || {
      dir_symlink_guard_state(&watcher, &intern(&ctx)) == Some((true, true))
        && recorder.has_changed(&file)
    },
    "file-only watch to attach ParentGuard and report same-aged replacement file",
  )
  .await;

  sleep(Duration::from_millis(250)).await;
  recorder.clear();
  fs::remove_file(&ctx).expect("unlink symlink ctx");
  wait_until(
    || recorder.has_deleted(&file),
    "unlink symlink ctx to delete watched file entry",
  )
  .await;
  assert_eq!(
    snapshot_entry(&watcher.collect_time_info_entries().0, &file),
    Some(TimeInfoEntry::Null)
  );

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn shared_symlink_target_replacement_and_target_removal() {
  setup_test_fs_accuracy();

  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let external = root.join("external");
  let pkg = external.join("pkg");
  let pkg_file = pkg.join("file.js");
  let app = root.join("app");
  let link = app.join("link");
  let other = app.join("other");
  let staged = root.join("staged");

  fs::create_dir_all(&pkg).expect("create external/pkg");
  fs::write(&pkg_file, "v1").expect("write external/pkg/file.js");
  fs::create_dir_all(&app).expect("create app");
  fs::create_dir_all(&staged).expect("create staged");
  fs::write(staged.join("new.js"), "staged").expect("write staged/new.js");
  symlink(&pkg, &link).expect("create app/link");
  symlink(&pkg, &other).expect("create app/other");

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(50),
      follow_symlinks: false,
      ..Default::default()
    },
    FsWatcherIgnored::None,
  );
  let recorder = BatchRecorder::default();
  watcher
    .watch(
      (empty(), empty()),
      (
        [intern(&external), intern(&link), intern(&other)].into_iter(),
        empty(),
      ),
      (empty(), empty()),
      SystemTime::now() + Duration::from_secs(60),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  assert_eq!(
    dir_symlink_guard_state(&watcher, &intern(&link)),
    Some((true, true))
  );
  assert_eq!(
    dir_symlink_guard_state(&watcher, &intern(&other)),
    Some((true, true))
  );

  // Replace only `app/link` with a real dir while `app/other` stays pointing to `external/pkg`.
  fs::remove_file(&link).expect("unlink app/link");
  fs::rename(&staged, &link).expect("replace app/link with real dir");
  wait_until(
    || {
      dir_symlink_guard_state(&watcher, &intern(&link)) == Some((false, false))
        && is_present(&watcher.collect_time_info_entries().0, &link.join("new.js"))
    },
    "app/link replaced with real dir while app/other stays guarded",
  )
  .await;
  assert_eq!(
    dir_symlink_guard_state(&watcher, &intern(&other)),
    Some((true, true))
  );
  assert!(dir_symlink_guard_state(&watcher, &intern(&app)).is_some());

  wait_until(
    || {
      let (changed, deleted) = watcher.peek_aggregated();
      changed.is_empty() && deleted.is_empty()
    },
    "app/link swap aggregate to settle",
  )
  .await;
  sleep(Duration::from_millis(400)).await;
  recorder.clear();
  fs::write(&pkg_file, "v2").expect("edit external/pkg/file.js");
  wait_until(
    || recorder.has_changed(&other),
    "shared target edit to notify app/other",
  )
  .await;
  assert!(
    !recorder.has_changed(&link),
    "replaced app/link must not notify on former target edits"
  );

  // Delete `external/pkg` directly while `external` itself is watched.
  sleep(Duration::from_millis(250)).await;
  recorder.clear();
  fs::remove_dir_all(&pkg).expect("remove external/pkg");
  wait_until(
    || recorder.has_deleted(&other),
    "removing real target to notify symlink alias app/other even when external is watched",
  )
  .await;
  assert_eq!(
    snapshot_entry(&watcher.collect_time_info_entries().1, &other),
    Some(TimeInfoEntry::Null)
  );

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn symlink_dir_replaced_with_file_keeps_parent_guard_and_recovers_as_dir() {
  setup_test_fs_accuracy();

  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let ctx = root.join("parent/ctx");
  let old = root.join("old");

  fs::create_dir_all(ctx.parent().expect("parent")).expect("create parent");
  fs::create_dir_all(&old).expect("create old");
  symlink(&old, &ctx).expect("create symlink ctx");

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(50),
      follow_symlinks: false,
      ..Default::default()
    },
    FsWatcherIgnored::None,
  );
  let recorder = BatchRecorder::default();
  watcher
    .watch(
      (empty(), empty()),
      (once(intern(&ctx)), empty()),
      (empty(), empty()),
      SystemTime::now() + Duration::from_secs(60),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  assert_eq!(
    dir_symlink_guard_state(&watcher, &intern(&ctx)),
    Some((true, true))
  );

  sleep(Duration::from_millis(200)).await;
  recorder.clear();
  fs::remove_file(&ctx).expect("unlink symlink ctx");
  fs::write(&ctx, "regular file").expect("replace ctx with regular file");
  wait_until(
    || {
      recorder.has_deleted(&ctx)
        && snapshot_entry(&watcher.collect_time_info_entries().1, &ctx) == Some(TimeInfoEntry::Null)
    },
    "symlink replaced with regular file to report deletion and Null snapshot",
  )
  .await;
  assert!(
    matches!(
      dir_symlink_guard_state(&watcher, &intern(&ctx)),
      Some((_, true))
    ),
    "ParentGuard must remain attached while path is a regular file"
  );

  fs::remove_file(&ctx).expect("remove regular file ctx");
  fs::create_dir(&ctx).expect("recreate real dir ctx");
  fs::write(ctx.join("ok.js"), "ok").expect("write ctx/ok.js");
  wait_until(
    || {
      dir_symlink_guard_state(&watcher, &intern(&ctx)) == Some((false, false))
        && is_present(&watcher.collect_time_info_entries().0, &ctx.join("ok.js"))
    },
    "recreating real dir ctx to recover and release ParentGuard",
  )
  .await;

  watcher.close().await.expect("close watcher");
}
