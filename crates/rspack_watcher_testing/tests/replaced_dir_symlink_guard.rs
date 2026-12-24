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
  TimeInfoEntry,
  testing::{DirectoryAnalyzer, dir_symlink_guard_state, setup_test_fs_accuracy},
};
use tokio::{
  sync::Notify,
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
  loop {
    if predicate() {
      return;
    }
    assert!(Instant::now() < deadline, "timed out waiting for {label}");
    sleep(Duration::from_millis(20)).await;
  }
}

fn dir_snapshot_entry(watcher: &FsWatcher, path: &Path) -> Option<TimeInfoEntry> {
  let (_, dirs) = watcher.collect_time_info_entries();
  dirs
    .into_iter()
    .rev()
    .find(|(name, _)| Path::new(name) == path)
    .map(|(_, entry)| entry)
}

fn analyzer_dir_snapshot_entry(analyzer: &DirectoryAnalyzer, path: &Path) -> Option<TimeInfoEntry> {
  let (_, dirs) = analyzer.collect_time_info_entries();
  dirs
    .into_iter()
    .rev()
    .find(|(name, _)| Path::new(name) == path)
    .map(|(_, entry)| entry)
}

#[tokio::test]
async fn dir_self_removed_attaches_parent_guard_when_dir_replaced_with_symlink() {
  setup_test_fs_accuracy();

  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let parent = root.join("parent");
  let ctx = parent.join("ctx");
  let target = root.join("external_target");
  let old = root.join("ctx.old");

  fs::create_dir_all(&ctx).expect("create ctx");
  fs::write(ctx.join("orig.js"), "orig").expect("write orig.js");
  fs::create_dir_all(&target).expect("create target");
  fs::write(target.join("from_target.js"), "target").expect("write from_target.js");

  let mut analyzer = DirectoryAnalyzer::with_follow_symlinks(false);
  analyzer
    .register_and_scan_context(intern(&ctx), SystemTime::now() + Duration::from_secs(60))
    .await
    .expect("register ctx");

  assert_eq!(
    analyzer.dir_symlink_guard_state(&intern(&ctx)),
    Some((false, false))
  );
  assert!(
    !analyzer
      .analyze()
      .iter()
      .any(|(p, _)| *p == intern(&parent)),
    "ordinary watched dir must not watch its parent before replacement"
  );

  // Replace the real directory in-place with a directory symlink before DirSelfRemoved runs.
  fs::rename(&ctx, &old).expect("move ctx away");
  symlink(&target, &ctx).expect("replace ctx with symlink");
  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(ctx.as_std_path().to_path_buf()),
  );

  wait_until(
    || analyzer.dir_symlink_guard_state(&intern(&ctx)) == Some((true, true)),
    "is_symlink_dir and parent_guard updated after real dir -> symlink dir replacement",
  )
  .await;
  assert!(
    analyzer
      .analyze()
      .iter()
      .any(|(p, _)| *p == intern(&parent)),
    "parent directory must be watched via ParentGuard after replacement with symlink"
  );

  // Wait for the parent guard's initial scan to index the symlink entry before removing it.
  let from_target = ctx.join("from_target.js");
  wait_until(
    || {
      let (files, _) = analyzer.collect_time_info_entries();
      files.iter().any(|(name, _)| Path::new(name) == from_target)
    },
    "replaced symlink directory rescanned",
  )
  .await;
  // Drain replacement change events before testing symlink removal.
  while timeout(Duration::from_millis(50), analyzer.next_events())
    .await
    .is_ok()
  {}

  // Unlink only the symlink while its canonical target stays intact on disk.
  fs::remove_file(&ctx).expect("unlink symlink ctx");
  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::File)).add_path(ctx.as_std_path().to_path_buf()),
  );

  let mut saw_remove = false;
  let deadline = Instant::now() + Duration::from_secs(5);
  while !saw_remove {
    let remaining = deadline.saturating_duration_since(Instant::now());
    let events = timeout(remaining, analyzer.next_events())
      .await
      .expect("timed out waiting for symlink removal event");
    if events
      .iter()
      .any(|(path, kind)| *path == intern(&ctx) && *kind == FsEventKind::Remove)
    {
      saw_remove = true;
    }
  }
  assert_eq!(
    analyzer_dir_snapshot_entry(&analyzer, &ctx),
    Some(TimeInfoEntry::Null),
    "unlinked symlink dir must read as Null in time info snapshot"
  );
}

#[tokio::test]
async fn dir_self_removed_releases_parent_guard_when_symlink_dir_replaced_with_real_dir() {
  setup_test_fs_accuracy();

  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let parent = root.join("parent");
  let ctx = parent.join("ctx");
  let target = root.join("external_target");

  fs::create_dir_all(&parent).expect("create parent");
  fs::create_dir_all(&target).expect("create target");
  fs::write(target.join("from_target.js"), "target").expect("write from_target.js");
  symlink(&target, &ctx).expect("create symlink ctx");

  let mut analyzer = DirectoryAnalyzer::with_follow_symlinks(false);
  analyzer
    .register_and_scan_context(intern(&ctx), SystemTime::now() + Duration::from_secs(60))
    .await
    .expect("register symlink ctx");

  assert_eq!(
    analyzer.dir_symlink_guard_state(&intern(&ctx)),
    Some((true, true))
  );
  assert!(
    analyzer
      .analyze()
      .iter()
      .any(|(p, _)| *p == intern(&parent)),
    "symlink dir must hold a ParentGuard watch on its parent"
  );

  // Replace the symlink in-place with a real directory, then deliver a self-remove event
  // targeted only at `ctx` (via its canonical target mapping) so handle_dir_self_removed runs.
  fs::remove_file(&ctx).expect("unlink symlink ctx");
  fs::create_dir(&ctx).expect("create real dir ctx");
  fs::write(ctx.join("real.js"), "real").expect("write real.js");
  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(target.as_std_path().to_path_buf()),
  );

  wait_until(
    || analyzer.dir_symlink_guard_state(&intern(&ctx)) == Some((false, false)),
    "is_symlink_dir cleared and parent_guard released after symlink dir -> real dir replacement",
  )
  .await;
  assert!(
    !analyzer
      .analyze()
      .iter()
      .any(|(p, _)| *p == intern(&parent)),
    "internal-only parent directory must be torn down after releasing ParentGuard"
  );

  let real_file = ctx.join("real.js");
  wait_until(
    || {
      let (files, _) = analyzer.collect_time_info_entries();
      files.iter().any(|(name, _)| Path::new(name) == real_file)
    },
    "real directory rescanned after replacing symlink",
  )
  .await;
  while timeout(Duration::from_millis(50), analyzer.next_events())
    .await
    .is_ok()
  {}

  // Removing the real directory must report removal and clear the snapshot.
  fs::remove_dir_all(&ctx).expect("remove real dir ctx");
  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(ctx.as_std_path().to_path_buf()),
  );
  let mut saw_remove = false;
  let deadline = Instant::now() + Duration::from_secs(5);
  while !saw_remove {
    let remaining = deadline.saturating_duration_since(Instant::now());
    let events = timeout(remaining, analyzer.next_events())
      .await
      .expect("timed out waiting for real dir removal event");
    if events
      .iter()
      .any(|(path, kind)| *path == intern(&ctx) && *kind == FsEventKind::Remove)
    {
      saw_remove = true;
    }
  }
  assert_eq!(
    analyzer_dir_snapshot_entry(&analyzer, &ctx),
    Some(TimeInfoEntry::Null),
    "removed real dir must read as Null in time info snapshot"
  );
}

#[tokio::test]
async fn parent_explicit_remove_recovers_dir_replaced_with_symlink() {
  setup_test_fs_accuracy();

  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let parent = root.join("parent");
  let sibling = parent.join("sibling.js");
  let ctx = parent.join("ctx");
  let target = root.join("external_target");
  let old = root.join("ctx.old");

  fs::create_dir_all(&ctx).expect("create ctx");
  fs::write(&sibling, "sibling").expect("write sibling");
  fs::create_dir_all(&target).expect("create target");
  fs::write(target.join("from_target.js"), "target").expect("write from_target.js");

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
    || {
      let (files, _) = analyzer.collect_time_info_entries();
      files.iter().any(|(name, _)| Path::new(name) == sibling)
    },
    "initial scans completed",
  )
  .await;

  assert_eq!(
    analyzer.dir_symlink_guard_state(&intern(&ctx)),
    Some((false, false))
  );

  // Replace real dir `ctx` with a symlink while `parent` is already watched;
  // deliver Remove on `parent/ctx` after the symlink is already in place.
  fs::rename(&ctx, &old).expect("move ctx away");
  symlink(&target, &ctx).expect("replace ctx with symlink");
  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(ctx.as_std_path().to_path_buf()),
  );

  wait_until(
    || {
      analyzer.dir_exists(&intern(&ctx)) == Some(true)
        && analyzer.dir_symlink_guard_state(&intern(&ctx)) == Some((true, true))
    },
    "ctx recovered as existing symlink dir with ParentGuard after parent explicit_remove",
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

  let mut saw_remove = false;
  let deadline = Instant::now() + Duration::from_secs(5);
  while !saw_remove {
    let remaining = deadline.saturating_duration_since(Instant::now());
    let events = timeout(remaining, analyzer.next_events())
      .await
      .expect("timed out waiting for symlink removal event");
    if events
      .iter()
      .any(|(path, kind)| *path == intern(&ctx) && *kind == FsEventKind::Remove)
    {
      saw_remove = true;
    }
  }
  assert_eq!(
    analyzer_dir_snapshot_entry(&analyzer, &ctx),
    Some(TimeInfoEntry::Null)
  );
}

#[tokio::test]
async fn real_dir_replaced_with_symlink_attaches_parent_guard_and_reports_unlink() {
  setup_test_fs_accuracy();

  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let parent = root.join("parent");
  let ctx = parent.join("ctx");
  let target = root.join("external_target");
  let old = root.join("ctx.old");

  fs::create_dir_all(&ctx).expect("create ctx");
  fs::write(ctx.join("orig.js"), "orig").expect("write orig.js");
  fs::create_dir_all(&target).expect("create target");
  fs::write(target.join("from_target.js"), "target").expect("write from_target.js");

  let entered = Arc::new(Notify::new());
  let release = Arc::new(Notify::new());
  let gate_armed = Arc::new(AtomicBool::new(false));
  let gate_hit = Arc::new(AtomicBool::new(false));
  let ctx_str = ctx.to_string();
  let ignored = FsWatcherIgnored::Function(Arc::new({
    let entered = Arc::clone(&entered);
    let release = Arc::clone(&release);
    let gate_armed = Arc::clone(&gate_armed);
    let gate_hit = Arc::clone(&gate_hit);
    move |path: String| {
      let hold = path == ctx_str
        && gate_armed.load(Ordering::SeqCst)
        && !gate_hit.swap(true, Ordering::SeqCst);
      let entered = Arc::clone(&entered);
      let release = Arc::clone(&release);
      Box::pin(async move {
        if hold {
          entered.notify_one();
          release.notified().await;
        }
        false
      })
    }
  }));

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

  // Arm the async ignored gate so the symlink is guaranteed to be in place before
  // `handle_dir_self_removed` runs, exercising its in-place replacement branch deterministically.
  gate_armed.store(true, Ordering::SeqCst);
  fs::rename(&ctx, &old).expect("move ctx away");
  timeout(Duration::from_secs(5), entered.notified())
    .await
    .expect("DirSelfRemoved ignored gate must trigger after moving ctx away");
  symlink(&target, &ctx).expect("replace ctx with symlink");
  release.notify_one();

  let from_target = ctx.join("from_target.js");
  wait_until(
    || {
      dir_symlink_guard_state(&watcher, &intern(&ctx)) == Some((true, true))
        && watcher
          .collect_time_info_entries()
          .0
          .iter()
          .any(|(name, _)| Path::new(name) == from_target)
    },
    "replaced symlink dir to attach ParentGuard and scan target",
  )
  .await;

  // Let any replacement burst aggregate settle before deleting the symlink.
  sleep(Duration::from_millis(250)).await;
  recorder.clear();

  // Delete only the symlink while `target` remains on disk.
  fs::remove_file(&ctx).expect("unlink symlink ctx");

  wait_until(
    || recorder.has_deleted(&ctx),
    "removal callback after unlinking replaced directory symlink",
  )
  .await;
  assert_eq!(
    dir_snapshot_entry(&watcher, &ctx),
    Some(TimeInfoEntry::Null),
    "unlinked directory symlink must be Null in collect_time_info_entries()"
  );

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn symlink_dir_replaced_with_real_dir_releases_parent_guard_and_tracks_real_dir() {
  setup_test_fs_accuracy();

  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let parent = root.join("parent");
  let ctx = parent.join("ctx");
  let target = root.join("external_target");

  fs::create_dir_all(&parent).expect("create parent");
  fs::create_dir_all(&target).expect("create target");
  fs::write(target.join("from_target.js"), "target").expect("write from_target.js");
  symlink(&target, &ctx).expect("create symlink ctx");

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(100),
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

  // Replace the directory symlink in-place with an ordinary directory.
  fs::remove_file(&ctx).expect("unlink symlink ctx");
  fs::create_dir(&ctx).expect("create real dir ctx");
  fs::write(ctx.join("real.js"), "v1").expect("write real.js");

  let real_file = ctx.join("real.js");
  wait_until(
    || {
      dir_symlink_guard_state(&watcher, &intern(&ctx)) == Some((false, false))
        && watcher
          .collect_time_info_entries()
          .0
          .iter()
          .any(|(name, _)| Path::new(name) == real_file)
    },
    "symlink dir replaced with real dir to clear is_symlink_dir and release ParentGuard",
  )
  .await;

  sleep(Duration::from_millis(250)).await;
  recorder.clear();

  // Subsequent writes inside the new real directory must be observed.
  fs::write(&real_file, "v2").expect("edit real.js");
  wait_until(
    || recorder.has_changed(&ctx),
    "change callback for edit inside new real directory",
  )
  .await;

  sleep(Duration::from_millis(250)).await;
  recorder.clear();

  // Removing the real directory must still emit deletion and clear the snapshot.
  fs::remove_dir_all(&ctx).expect("remove real dir ctx");
  wait_until(
    || recorder.has_deleted(&ctx),
    "removal callback after deleting replacement real directory",
  )
  .await;
  assert_eq!(
    dir_snapshot_entry(&watcher, &ctx),
    Some(TimeInfoEntry::Null),
    "deleted real dir must be Null in collect_time_info_entries()"
  );

  watcher.close().await.expect("close watcher");
}
