#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::{
  fs,
  sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
  },
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path, Utf8PathBuf as PathBuf};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsEventKind, FsWatcher, FsWatcherIgnored, TimeInfoEntries,
  TimeInfoEntry, testing::ScanHarness,
};
use tokio::sync::Notify;

struct Gate {
  released: AtomicBool,
  notify: Notify,
}

impl Gate {
  fn new() -> Arc<Self> {
    Arc::new(Self {
      released: AtomicBool::new(false),
      notify: Notify::new(),
    })
  }

  fn release(&self) {
    self.released.store(true, Ordering::SeqCst);
    self.notify.notify_waiters();
  }

  async fn wait(&self) {
    loop {
      let notified = self.notify.notified();
      tokio::pin!(notified);
      notified.as_mut().enable();
      if self.released.load(Ordering::SeqCst) {
        return;
      }
      notified.await;
    }
  }
}

#[derive(Clone)]
struct NoopCapture;

impl EventAggregateHandler for NoopCapture {
  fn on_event_handle(&self, _: FxHashSet<String>, _: FxHashSet<String>) {}

  fn on_error(&self, error: rspack_error::Error) {
    panic!("unexpected watcher error: {error}");
  }
}

impl EventHandler for NoopCapture {}

#[cfg(unix)]
struct RestorePermissionsOnDrop(PathBuf, u32);

#[cfg(unix)]
impl Drop for RestorePermissionsOnDrop {
  fn drop(&mut self) {
    let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(self.1));
  }
}

fn intern(path: impl AsRef<Path>) -> InternedPath {
  InternedPath::from(path.as_ref())
}

fn find_entry<'a>(entries: &'a TimeInfoEntries, target: &Path) -> Option<&'a TimeInfoEntry> {
  entries
    .iter()
    .find(|(path, _)| Path::new(path) == target)
    .map(|(_, entry)| entry)
}

#[tokio::test]
async fn request_again_during_scan_discards_stale_snapshot_and_preserves_initial_mode() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp.path().assert_utf8().to_path_buf();

  // Part A: stale incremental scan interrupted by request_again must not commit removals.
  let dir = root.join("stale");
  fs::create_dir(&dir).expect("create dir");
  let keep = dir.join("keep.js");
  let other = dir.join("other.js");
  fs::write(&keep, "keep").expect("write keep.js");
  fs::write(&other, "other").expect("write other.js");

  let armed = Arc::new(AtomicBool::new(false));
  let entered = Gate::new();
  let gate = Gate::new();
  let paused_once = Arc::new(AtomicBool::new(false));

  let armed_c = Arc::clone(&armed);
  let entered_c = Arc::clone(&entered);
  let gate_c = Arc::clone(&gate);
  let target_c = other.clone();
  let ignored = FsWatcherIgnored::Function(Arc::new(move |candidate: String| {
    let pause = armed_c.load(Ordering::SeqCst)
      && Path::new(&candidate) == target_c
      && !paused_once.swap(true, Ordering::SeqCst);
    let entered = Arc::clone(&entered_c);
    let gate = Arc::clone(&gate_c);
    Box::pin(async move {
      if pause {
        entered.release();
        gate.wait().await;
      }
      false
    })
  }));

  let harness = Arc::new(ScanHarness::new(ignored, false));
  let dir_p = intern(&dir);
  let keep_p = intern(&keep);
  harness
    .update(
      (vec![keep_p.clone()], vec![]),
      (vec![dir_p.clone()], vec![]),
      (vec![], vec![]),
      SystemTime::now(),
    )
    .await
    .expect("register stale case");

  let _ = harness.scan_directory(&dir_p, true).await;

  // Remove keep.js, arm pause, start incremental scan that reads the dir without keep.js.
  fs::remove_file(&keep).expect("remove keep.js");
  armed.store(true, Ordering::SeqCst);

  let h_bg = Arc::clone(&harness);
  let dir_bg = dir_p.clone();
  let first_scan = tokio::spawn(async move { h_bg.scan_directory(&dir_bg, false).await });

  tokio::time::timeout(Duration::from_secs(5), entered.wait())
    .await
    .expect("timed out waiting for async ignored pause");

  // Restore keep.js and queue request_again before releasing the paused first scan.
  fs::write(&keep, "restored").expect("restore keep.js");
  let (dup_events, _) = harness.scan_directory(&dir_p, false).await;
  assert!(dup_events.is_empty());
  assert!(
    harness
      .directory_state(&dir_p)
      .expect("directory state")
      .scan_again
  );

  gate.release();
  let (events, _) = tokio::time::timeout(Duration::from_secs(5), first_scan)
    .await
    .expect("timed out waiting for restarted scan")
    .expect("scan task panicked");

  assert!(
    !events.contains(&(keep_p.clone(), FsEventKind::Remove)),
    "stale snapshot emitted false removal for {}: {events:?}",
    keep.as_str()
  );
  let state = harness.directory_state(&dir_p).expect("state after scan");
  assert!(state.files.contains(&keep_p));
  let (files, _) = harness.collect_time_info_entries();
  assert!(matches!(
    find_entry(&files, &keep),
    Some(TimeInfoEntry::Entry { .. })
  ));

  // Part B: early restart triggered by Incremental request_again preserves Initial scan semantics.
  let dir2 = root.join("initial_preserve");
  fs::create_dir(&dir2).expect("create dir2");
  let present = dir2.join("a.js");
  let missing = dir2.join("missing.js");
  fs::write(&present, "a").expect("write a.js");

  let entered2 = Gate::new();
  let gate2 = Gate::new();
  let paused2 = Arc::new(AtomicBool::new(false));
  let entered2_c = Arc::clone(&entered2);
  let gate2_c = Arc::clone(&gate2);
  let target2_c = present.clone();
  let ignored2 = FsWatcherIgnored::Function(Arc::new(move |candidate: String| {
    let pause = Path::new(&candidate) == target2_c && !paused2.swap(true, Ordering::SeqCst);
    let entered = Arc::clone(&entered2_c);
    let gate = Arc::clone(&gate2_c);
    Box::pin(async move {
      if pause {
        entered.release();
        gate.wait().await;
      }
      false
    })
  }));

  let harness2 = Arc::new(ScanHarness::new(ignored2, false));
  let dir2_p = intern(&dir2);
  let missing_p = intern(&missing);
  harness2
    .update(
      (vec![missing_p.clone()], vec![]),
      (vec![dir2_p.clone()], vec![]),
      (vec![], vec![]),
      SystemTime::now() - Duration::from_secs(10),
    )
    .await
    .expect("register initial preserve case");

  let h2_bg = Arc::clone(&harness2);
  let dir2_bg = dir2_p.clone();
  let initial_scan = tokio::spawn(async move { h2_bg.scan_directory(&dir2_bg, true).await });

  tokio::time::timeout(Duration::from_secs(5), entered2.wait())
    .await
    .expect("timed out waiting for initial scan pause");

  let _ = harness2.scan_directory(&dir2_p, false).await;
  gate2.release();

  let (events2, _) = tokio::time::timeout(Duration::from_secs(5), initial_scan)
    .await
    .expect("timed out waiting for initial restart")
    .expect("initial scan task panicked");

  assert!(
    events2.contains(&(missing_p, FsEventKind::Remove)),
    "expected preserved initial scan to emit missing removal, got {events2:?}"
  );
  assert!(
    !harness2
      .directory_state(&dir2_p)
      .expect("dir2 state")
      .initial_scan
  );
}

#[tokio::test]
async fn closing_watcher_cancels_blocked_async_ignored_scan_promptly() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp.path().assert_utf8().to_path_buf();
  for idx in 0..128 {
    fs::write(root.join(format!("f_{idx}.js")), "x").expect("write file");
  }

  // Part A: ScanHarness::close() unblocks ScanScheduler and halts pending ignored callbacks.
  let entered = Gate::new();
  let calls = Arc::new(AtomicUsize::new(0));
  let entered_c = Arc::clone(&entered);
  let calls_c = Arc::clone(&calls);
  let ignored = FsWatcherIgnored::Function(Arc::new(move |candidate: String| {
    let should_block = candidate.ends_with(".js");
    let entered = Arc::clone(&entered_c);
    let gate_calls = Arc::clone(&calls_c);
    Box::pin(async move {
      if !should_block {
        return false;
      }
      gate_calls.fetch_add(1, Ordering::SeqCst);
      entered.release();
      std::future::pending::<bool>().await
    })
  }));

  let harness = Arc::new(ScanHarness::new(ignored, false));
  let delta = harness
    .update(
      (vec![], vec![]),
      (vec![intern(&root)], vec![]),
      (vec![], vec![]),
      SystemTime::now(),
    )
    .await
    .expect("register harness");

  let h_bg = Arc::clone(&harness);
  let scan_handle = tokio::spawn(async move {
    h_bg
      .scan_directory_tree(delta.dirs_to_scan, true, None)
      .await
  });

  tokio::time::timeout(Duration::from_secs(5), entered.wait())
    .await
    .expect("timed out waiting for ignored callback");

  harness.close();
  tokio::time::timeout(Duration::from_secs(2), scan_handle)
    .await
    .expect("scan_directory_tree did not abort promptly on close()")
    .expect("scan_directory_tree panicked");
  assert!(
    calls.load(Ordering::SeqCst) <= 64,
    "expected bounded in-flight callbacks <= 64, got {}",
    calls.load(Ordering::SeqCst)
  );

  // Part B: FsWatcher::close() unblocks ControlRunner while watch() initial scan is stuck.
  let entered2 = Gate::new();
  let calls2 = Arc::new(AtomicUsize::new(0));
  let entered2_c = Arc::clone(&entered2);
  let calls2_c = Arc::clone(&calls2);
  let ignored2 = FsWatcherIgnored::Function(Arc::new(move |candidate: String| {
    let should_block = candidate.ends_with(".js");
    let entered = Arc::clone(&entered2_c);
    let calls = Arc::clone(&calls2_c);
    Box::pin(async move {
      if !should_block {
        return false;
      }
      calls.fetch_add(1, Ordering::SeqCst);
      entered.release();
      std::future::pending::<bool>().await
    })
  }));

  let watcher = Arc::new(FsWatcher::new(Default::default(), ignored2));
  let w_bg = Arc::clone(&watcher);
  let root_p = intern(&root);
  let watch_handle = tokio::spawn(async move {
    w_bg
      .watch(
        (std::iter::empty(), std::iter::empty()),
        (std::iter::once(root_p), std::iter::empty()),
        (std::iter::empty(), std::iter::empty()),
        SystemTime::now(),
        Box::new(NoopCapture),
        Box::new(NoopCapture),
      )
      .await;
  });

  tokio::time::timeout(Duration::from_secs(5), entered2.wait())
    .await
    .expect("timed out waiting for watcher ignored callback");

  tokio::time::timeout(Duration::from_secs(3), watcher.close())
    .await
    .expect("FsWatcher::close() hung with blocked async ignored")
    .expect("FsWatcher::close() failed");
  tokio::time::timeout(Duration::from_secs(2), watch_handle)
    .await
    .expect("watch() did not settle after close()")
    .expect("watch task panicked");
  assert!(
    calls2.load(Ordering::SeqCst) <= 64,
    "expected bounded in-flight callbacks <= 64, got {}",
    calls2.load(Ordering::SeqCst)
  );
}

#[cfg(unix)]
#[tokio::test]
async fn parent_without_execute_permission_does_not_mark_child_absent() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();

  let noexec = root.join("noexec");
  let child = noexec.join("child");
  let missing = root.join("missing");
  fs::create_dir(&noexec).expect("create noexec");
  fs::create_dir(&child).expect("create child");
  fs::write(child.join("a.js"), "x").expect("write a.js");

  let _restore = RestorePermissionsOnDrop(noexec.clone(), 0o700);
  fs::set_permissions(&noexec, fs::Permissions::from_mode(0o600)).expect("chmod 0o600");
  if fs::read_dir(&child).is_ok() {
    return;
  }

  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let child_p = intern(&child);
  let missing_p = intern(&missing);
  let delta = harness
    .update(
      (vec![], vec![]),
      (vec![child_p.clone(), missing_p.clone()], vec![]),
      (vec![], vec![]),
      SystemTime::now(),
    )
    .await
    .expect("register child and missing");

  let _ = harness
    .scan_directory_tree(delta.dirs_to_scan, true, None)
    .await;

  assert!(harness.is_absent_dir(&missing_p));
  assert!(!harness.is_absent_dir(&child_p));
}

#[tokio::test]
async fn panicking_async_ignored_task_aborts_scan_without_dropping_existing_files() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp.path().assert_utf8().to_path_buf();
  let dir = root.join("dir");
  fs::create_dir(&dir).expect("create dir");
  let a = dir.join("a.js");
  let b = dir.join("b.js");
  let c = dir.join("c.js");
  fs::write(&a, "a").expect("write a.js");
  fs::write(&b, "b").expect("write b.js");
  fs::write(&c, "c").expect("write c.js");

  let panic_armed = Arc::new(AtomicBool::new(false));
  let panic_armed_c = Arc::clone(&panic_armed);
  let panic_target = b.clone();
  let ignored = FsWatcherIgnored::Function(Arc::new(move |candidate: String| {
    let should_panic =
      panic_armed_c.load(Ordering::SeqCst) && Path::new(&candidate) == panic_target;
    Box::pin(async move {
      assert!(!should_panic, "simulated async ignored panic");
      false
    })
  }));

  let harness = ScanHarness::new(ignored, false);
  let dir_p = intern(&dir);
  let a_p = intern(&a);
  let b_p = intern(&b);
  let c_p = intern(&c);
  harness
    .update(
      (vec![], vec![]),
      (vec![dir_p.clone()], vec![]),
      (vec![], vec![]),
      SystemTime::now(),
    )
    .await
    .expect("register dir");

  let _ = harness.scan_directory(&dir_p, true).await;
  let initial_state = harness.directory_state(&dir_p).expect("initial state");
  assert!(initial_state.files.contains(&a_p));
  assert!(initial_state.files.contains(&b_p));
  assert!(initial_state.files.contains(&c_p));

  panic_armed.store(true, Ordering::SeqCst);
  let (events, _) = harness.scan_directory(&dir_p, false).await;
  assert!(
    events.is_empty(),
    "aborted scan must not emit false deletion/change events: {events:?}"
  );

  let state = harness.directory_state(&dir_p).expect("state after abort");
  assert!(!state.scanning, "aborted scan must release scan lease");
  assert!(state.files.contains(&a_p));
  assert!(state.files.contains(&b_p));
  assert!(state.files.contains(&c_p));

  let (files, _) = harness.collect_time_info_entries();
  assert!(matches!(
    find_entry(&files, &b),
    Some(TimeInfoEntry::Entry { .. })
  ));
}

#[cfg(unix)]
#[tokio::test]
async fn parent_chmod_0o700_recovers_child_directory_watch_and_scan() {
  use notify::{
    Event, EventKind,
    event::{MetadataKind, ModifyKind},
  };
  use rspack_watcher::testing::DirectoryAnalyzer;
  use tokio::sync::mpsc;

  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();

  // Part A: DirectoryAnalyzer verifies non-reappearing parent metadata change recovers child.
  let noexec = root.join("noexec");
  let child = noexec.join("child");
  let a = child.join("a.js");
  fs::create_dir(&noexec).expect("create noexec");
  fs::create_dir(&child).expect("create child");
  fs::write(&a, "a").expect("write a.js");
  let _restore_a = RestorePermissionsOnDrop(noexec.clone(), 0o700);
  fs::set_permissions(&noexec, fs::Permissions::from_mode(0o600)).expect("chmod 0o600");
  if fs::read_dir(&child).is_ok() {
    return;
  }

  let mut analyzer = DirectoryAnalyzer::default();
  analyzer
    .register_and_scan_context(intern(&child), SystemTime::now())
    .await
    .expect("register child under 0o600 parent");

  let (files_before, _) = analyzer.collect_time_info_entries();
  assert!(
    find_entry(&files_before, &a).is_none(),
    "a.js should not be discovered while parent lacks execute permission"
  );

  fs::set_permissions(&noexec, fs::Permissions::from_mode(0o700)).expect("chmod 0o700");
  analyzer.on_native_event(
    Event::new(EventKind::Modify(ModifyKind::Metadata(
      MetadataKind::Permissions,
    )))
    .add_path(noexec.as_std_path().to_path_buf()),
  );
  let batch = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
    .await
    .expect("timed out waiting for parent chmod recovery batch");

  let (files_after, _) = analyzer.collect_time_info_entries();
  assert!(
    matches!(
      find_entry(&files_after, &a),
      Some(TimeInfoEntry::Entry { .. })
    ),
    "expected parent chmod 0o700 to scan and record {}",
    a.as_str()
  );
  assert!(
    batch.raw.iter().any(|(path, _)| path == &intern(&a)),
    "expected parent chmod recovery batch to emit raw event for {}",
    a.as_str()
  );

  // Part B: End-to-end FsWatcher recovers scanning and live watches under 0o600 -> 0o700 parent.
  #[derive(Clone)]
  struct RawCapture(mpsc::UnboundedSender<Result<String, String>>);
  impl EventAggregateHandler for RawCapture {
    fn on_event_handle(&self, _: FxHashSet<String>, _: FxHashSet<String>) {}
    fn on_error(&self, error: rspack_error::Error) {
      let _ = self.0.send(Err(error.to_string()));
    }
  }
  impl EventHandler for RawCapture {
    fn on_change(&self, path: String) -> rspack_error::Result<()> {
      let _ = self.0.send(Ok(path));
      Ok(())
    }
  }

  let noexec2 = root.join("noexec2");
  let child2 = noexec2.join("child2");
  let pre = child2.join("pre.js");
  let after = child2.join("after.js");
  let marker = root.join("marker");
  fs::create_dir(&noexec2).expect("create noexec2");
  fs::create_dir(&child2).expect("create child2");
  fs::write(&pre, "pre").expect("write pre.js");
  let _restore_b = RestorePermissionsOnDrop(noexec2.clone(), 0o700);
  fs::set_permissions(&noexec2, fs::Permissions::from_mode(0o600)).expect("chmod noexec2 0o600");

  let (tx, mut rx) = mpsc::unbounded_channel();
  let capture = RawCapture(tx);
  let watcher = FsWatcher::new(Default::default(), FsWatcherIgnored::None);
  watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (std::iter::once(intern(&child2)), std::iter::empty()),
      (std::iter::once(intern(&marker)), std::iter::empty()),
      SystemTime::now(),
      Box::new(capture.clone()),
      Box::new(capture),
    )
    .await;

  fs::set_permissions(&noexec2, fs::Permissions::from_mode(0o700)).expect("chmod noexec2 0o700");
  let pre_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  loop {
    let remaining = pre_deadline.saturating_duration_since(tokio::time::Instant::now());
    let next = tokio::time::timeout(remaining, rx.recv())
      .await
      .expect("timed out waiting for pre.js after parent chmod 0o700")
      .expect("watcher channel closed")
      .expect("unexpected watch error");
    if next == pre.as_str() {
      break;
    }
  }

  fs::write(&after, "after").expect("write after.js");
  fs::write(&marker, "done").expect("write marker");

  let mut saw_after = false;
  let after_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  loop {
    let remaining = after_deadline.saturating_duration_since(tokio::time::Instant::now());
    let next = tokio::time::timeout(remaining, rx.recv())
      .await
      .expect("timed out waiting for marker")
      .expect("watcher channel closed")
      .expect("unexpected watch error");
    if next == marker.as_str() {
      break;
    }
    saw_after |= next == after.as_str();
  }

  let late_deadline = tokio::time::Instant::now() + Duration::from_secs(1);
  while let Ok(Some(next)) = tokio::time::timeout(
    late_deadline.saturating_duration_since(tokio::time::Instant::now()),
    rx.recv(),
  )
  .await
  {
    let next = next.expect("unexpected watch error");
    saw_after |= next == after.as_str();
  }

  let (files2, _) = watcher.collect_time_info_entries();
  watcher.close().await.expect("close watcher");

  assert!(
    saw_after,
    "expected raw change event for {} after parent chmod 0o700",
    after.as_str()
  );
  assert!(
    matches!(find_entry(&files2, &pre), Some(TimeInfoEntry::Entry { .. })),
    "expected TimeInfoEntry for {} after parent chmod 0o700",
    pre.as_str()
  );
  assert!(
    matches!(
      find_entry(&files2, &after),
      Some(TimeInfoEntry::Entry { .. })
    ),
    "expected TimeInfoEntry for {} after parent chmod 0o700",
    after.as_str()
  );
}

#[cfg(unix)]
fn enforces_noexec_dir(root: &rspack_paths::Utf8Path) -> bool {
  let probe = root.join("noexec_probe");
  let child = probe.join("child");
  fs::create_dir_all(&child).expect("create probe");
  let _restore = RestorePermissionsOnDrop(probe.clone(), 0o700);
  fs::set_permissions(&probe, fs::Permissions::from_mode(0o600)).expect("chmod probe 0o600");
  fs::symlink_metadata(&child).is_err()
}

#[cfg(unix)]
fn permissions_event(path: &rspack_paths::Utf8Path) -> notify::Event {
  use notify::{
    Event, EventKind,
    event::{MetadataKind, ModifyKind},
  };
  Event::new(EventKind::Modify(ModifyKind::Metadata(
    MetadataKind::Permissions,
  )))
  .add_path(path.as_std_path().to_path_buf())
}

#[cfg(unix)]
async fn watch_and_scan_files(
  analyzer: &mut rspack_watcher::testing::DirectoryAnalyzer,
  files: &[&rspack_paths::Utf8Path],
  start: SystemTime,
) {
  let add = files.iter().map(intern).collect();
  analyzer
    .update((add, vec![]), (vec![], vec![]), (vec![], vec![]))
    .await
    .expect("watch files");
  analyzer.scan(start);
  tokio::time::sleep(Duration::from_millis(80)).await;
}

#[cfg(unix)]
#[tokio::test]
async fn native_file_watch_under_unsearchable_dir_reports_change_after_chmod() {
  use rspack_watcher::testing::DirectoryAnalyzer;

  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  if !enforces_noexec_dir(&root) {
    return;
  }

  let dir = root.join("src");
  fs::create_dir(&dir).expect("create src");
  let theme = dir.join("theme.js");
  fs::write(&theme, "v1").expect("write theme v1");
  let build_start = SystemTime::now();
  let _ = fs::read_to_string(&theme).expect("read theme v1");
  fs::write(&theme, "v2").expect("write theme v2");
  let _restore_dir = RestorePermissionsOnDrop(dir.clone(), 0o700);
  fs::set_permissions(&dir, fs::Permissions::from_mode(0o600)).expect("chmod src 0o600");

  let mut analyzer = DirectoryAnalyzer::default();
  watch_and_scan_files(&mut analyzer, &[&theme], build_start).await;

  fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("restore src 0o700");
  analyzer.on_native_event(permissions_event(&dir));

  let batch = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
    .await
    .expect("timed out waiting for theme.js recovery batch");
  let theme_p = intern(&theme);
  assert!(
    batch
      .dependencies
      .iter()
      .any(|(p, k)| p == &theme_p && matches!(k, FsEventKind::Create | FsEventKind::Change))
      && batch
        .raw
        .iter()
        .any(|(p, k)| p == &theme_p && matches!(k, FsEventKind::Create | FsEventKind::Change)),
    "expected Create/Change after chmod 0o700, got deps={:?}, raw={:?}",
    batch.dependencies,
    batch.raw
  );
  assert!(
    !batch
      .dependencies
      .contains(&(theme_p.clone(), FsEventKind::Remove))
      && !batch.raw.contains(&(theme_p, FsEventKind::Remove))
  );
  let (files, _) = analyzer.collect_time_info_entries();
  assert!(matches!(
    find_entry(&files, &theme),
    Some(TimeInfoEntry::Entry { .. })
  ));
}

#[cfg(unix)]
#[tokio::test]
async fn grandparent_chmod_recovers_unreadable_descendant_with_watched_middle_dir() {
  use rspack_watcher::testing::DirectoryAnalyzer;

  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  if !enforces_noexec_dir(&root) {
    return;
  }

  let a = root.join("a");
  let b = a.join("b");
  let c = b.join("c");
  let anchor_a = a.join("anchor.js");
  let middle_file = b.join("keep.js");
  let deep_file = c.join("deep.js");
  fs::create_dir_all(&c).expect("create a/b/c");
  fs::write(&anchor_a, "anchor").expect("write anchor.js");
  fs::write(&middle_file, "keep").expect("write keep.js");
  fs::write(&deep_file, "deep").expect("write deep.js");
  let _restore_a = RestorePermissionsOnDrop(a.clone(), 0o700);

  let mut analyzer = DirectoryAnalyzer::default();
  watch_and_scan_files(&mut analyzer, &[&anchor_a, &middle_file], SystemTime::now()).await;

  fs::set_permissions(&a, fs::Permissions::from_mode(0o600)).expect("chmod a 0o600");
  watch_and_scan_files(&mut analyzer, &[&deep_file], SystemTime::now()).await;

  fs::set_permissions(&a, fs::Permissions::from_mode(0o700)).expect("restore a 0o700");
  analyzer.on_native_event(permissions_event(&a));

  let batch = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
    .await
    .expect("timed out waiting for deep.js recovery after grandparent chmod");
  let deep_p = intern(&deep_file);
  assert!(
    batch
      .dependencies
      .iter()
      .any(|(p, k)| p == &deep_p && matches!(k, FsEventKind::Create | FsEventKind::Change)),
    "expected deep.js recovery event, got deps={:?}",
    batch.dependencies
  );
  let (files, _) = analyzer.collect_time_info_entries();
  assert!(matches!(
    find_entry(&files, &deep_file),
    Some(TimeInfoEntry::Entry { .. })
  ));
}
