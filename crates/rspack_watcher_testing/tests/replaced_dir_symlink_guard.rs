#![cfg(unix)]

use std::{
  fs,
  iter::{empty, once},
  os::unix::fs::symlink,
  sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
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
struct BatchRecorder(Arc<Mutex<(Vec<String>, Vec<String>)>>);

impl BatchRecorder {
  fn clear(&self) {
    let mut guard = self.0.lock().expect("recorder lock poisoned");
    guard.0.clear();
    guard.1.clear();
  }

  fn has_changed(&self, path: &Path) -> bool {
    self
      .0
      .lock()
      .expect("recorder lock poisoned")
      .0
      .iter()
      .any(|entry| Path::new(entry) == path)
  }

  fn has_deleted(&self, path: &Path) -> bool {
    self
      .0
      .lock()
      .expect("recorder lock poisoned")
      .1
      .iter()
      .any(|entry| Path::new(entry) == path)
  }
}

impl EventAggregateHandler for BatchRecorder {
  fn on_event_handle(&self, changed: FxHashSet<String>, deleted: FxHashSet<String>) {
    let mut guard = self.0.lock().expect("recorder lock poisoned");
    guard.0.extend(changed);
    guard.1.extend(deleted);
  }

  fn on_error(&self, error: rspack_error::Error) {
    panic!("unexpected watcher error: {error}");
  }
}

impl EventHandler for BatchRecorder {}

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
