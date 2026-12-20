#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::{
  fs,
  sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
  },
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path, Utf8PathBuf as PathBuf};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
  TimeInfoEntries, TimeInfoEntry, testing::ScanHarness,
};
use tokio::sync::{mpsc, watch};

#[cfg(unix)]
struct RestorePermissionsOnDrop(PathBuf, u32);

#[cfg(unix)]
impl Drop for RestorePermissionsOnDrop {
  fn drop(&mut self) {
    let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(self.1));
  }
}

#[derive(Clone)]
struct Capture(mpsc::UnboundedSender<Result<FxHashSet<String>, String>>);

impl EventAggregateHandler for Capture {
  fn on_event_handle(&self, changed: FxHashSet<String>, _deleted: FxHashSet<String>) {
    if !changed.is_empty() {
      let _ = self.0.send(Ok(changed));
    }
  }

  fn on_error(&self, error: rspack_error::Error) {
    let _ = self.0.send(Err(error.to_string()));
  }
}

impl EventHandler for Capture {}

fn intern(path: impl AsRef<Path>) -> InternedPath {
  InternedPath::from(path.as_ref())
}

fn find_entry<'a>(entries: &'a TimeInfoEntries, target: &Path) -> Option<&'a TimeInfoEntry> {
  entries
    .iter()
    .find(|(path, _)| Path::new(path) == target)
    .map(|(_, entry)| entry)
}

fn counting_ignored(
  delay_ms: u64,
  ignore: impl Fn(&str) -> bool + Send + Sync + 'static,
) -> (FsWatcherIgnored, Arc<AtomicUsize>) {
  let in_flight = Arc::new(AtomicUsize::new(0));
  let max_seen = Arc::new(AtomicUsize::new(0));
  let max_seen_out = Arc::clone(&max_seen);
  let ignore = Arc::new(ignore);

  let ignored = FsWatcherIgnored::Function(Arc::new(move |candidate: String| {
    let in_flight = Arc::clone(&in_flight);
    let max_seen = Arc::clone(&max_seen);
    let ignore = Arc::clone(&ignore);
    Box::pin(async move {
      let cur = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
      max_seen.fetch_max(cur, Ordering::SeqCst);
      tokio::time::sleep(Duration::from_millis(delay_ms)).await;
      in_flight.fetch_sub(1, Ordering::SeqCst);
      ignore(&candidate)
    })
  }));
  (ignored, max_seen_out)
}

#[tokio::test]
async fn scan_scheduler_bounds_concurrent_directory_scans() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp.path().assert_utf8().to_path_buf();

  let mut dirs = Vec::new();
  let mut markers = Vec::new();
  for idx in 0..16 {
    let dir = root.join(format!("dir_{idx}"));
    fs::create_dir(&dir).expect("create dir");
    let marker = dir.join("entry.js");
    fs::write(&marker, format!("export default {idx};")).expect("write entry");
    dirs.push(intern(&dir));
    markers.push(marker);
  }

  let (ignored, max_seen) = counting_ignored(20, |_| false);
  let harness = ScanHarness::new(ignored, false);
  let delta = harness
    .update(
      (vec![], vec![]),
      (dirs, vec![]),
      (vec![], vec![]),
      SystemTime::now(),
    )
    .await
    .expect("register 16 contexts");
  assert_eq!(delta.dirs_to_scan.len(), 16);

  let _ = harness
    .scan_directory_tree(delta.dirs_to_scan, true, None)
    .await;

  let peak = max_seen.load(Ordering::SeqCst);
  assert!(
    (2..=8).contains(&peak),
    "expected concurrent directory scans in 2..=8, got {peak}"
  );

  let (files, _) = harness.collect_time_info_entries();
  for marker in &markers {
    assert!(matches!(
      find_entry(&files, marker),
      Some(TimeInfoEntry::Entry { .. })
    ));
  }
}

#[tokio::test]
async fn scan_scheduler_does_not_stall_fast_directories_behind_slow_directory() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp.path().assert_utf8().to_path_buf();

  let slow_dir = root.join("dir_0");
  fs::create_dir(&slow_dir).expect("create slow dir");
  let slow_marker = slow_dir.join("slow.js");
  fs::write(&slow_marker, "slow").expect("write slow.js");

  let mut fast_dirs = Vec::new();
  for idx in 1..10 {
    let dir = root.join(format!("dir_{idx}"));
    fs::create_dir(&dir).expect("create fast dir");
    fs::write(dir.join("fast.js"), format!("fast {idx}")).expect("write fast.js");
    fast_dirs.push(intern(&dir));
  }

  let (entered_tx, mut entered_rx) = watch::channel(false);
  let (gate_tx, gate_rx) = watch::channel(false);
  let slow_target = slow_marker.clone();
  let ignored = FsWatcherIgnored::Function(Arc::new(move |candidate: String| {
    let is_slow = Path::new(&candidate) == slow_target;
    let entered_tx = entered_tx.clone();
    let mut gate_rx = gate_rx.clone();
    Box::pin(async move {
      if is_slow {
        let _ = entered_tx.send(true);
        let _ = gate_rx.wait_for(|&open| open).await;
      }
      false
    })
  }));

  let harness = Arc::new(ScanHarness::new(ignored, false));
  let mut all_dirs = vec![intern(&slow_dir)];
  all_dirs.extend(fast_dirs.clone());
  let delta = harness
    .update(
      (vec![], vec![]),
      (all_dirs, vec![]),
      (vec![], vec![]),
      SystemTime::now(),
    )
    .await
    .expect("register directories");

  let h_scan = Arc::clone(&harness);
  let scan_task = tokio::spawn(async move {
    h_scan
      .scan_directory_tree(delta.dirs_to_scan, true, None)
      .await
  });

  tokio::time::timeout(Duration::from_secs(5), entered_rx.wait_for(|&v| v))
    .await
    .expect("slow dir enters ignored gate")
    .expect("entered channel open");

  tokio::time::timeout(Duration::from_secs(5), async {
    while !fast_dirs.iter().all(|dir| {
      harness
        .directory_state(dir)
        .is_some_and(|st| !st.initial_scan && !st.scanning)
    }) {
      tokio::task::yield_now().await;
    }
  })
  .await
  .expect("fast directories must complete without waiting on gated slow directory");

  assert!(
    harness
      .directory_state(&intern(&slow_dir))
      .is_some_and(|st| st.scanning)
  );

  let _ = gate_tx.send(true);
  tokio::time::timeout(Duration::from_secs(5), scan_task)
    .await
    .expect("tree scan finishes after releasing gate")
    .expect("tree scan join succeeds");

  let (files, _) = harness.collect_time_info_entries();
  assert!(matches!(
    find_entry(&files, &slow_marker),
    Some(TimeInfoEntry::Entry { .. })
  ));
}

#[tokio::test]
async fn async_ignored_evaluates_large_directory_with_bounded_64_concurrency() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp.path().assert_utf8().to_path_buf();

  for idx in 0..256 {
    let name = if idx % 16 == 0 {
      format!("skip-{idx}.tmp")
    } else {
      format!("keep-{idx}.js")
    };
    fs::write(root.join(name), "x").expect("write file");
  }

  let (ignored, max_seen) = counting_ignored(5, |candidate| candidate.ends_with(".tmp"));
  let harness = ScanHarness::new(ignored, false);
  let delta = harness
    .update(
      (vec![], vec![]),
      (vec![intern(&root)], vec![]),
      (vec![], vec![]),
      SystemTime::now(),
    )
    .await
    .expect("register large directory");

  let _ = harness
    .scan_directory_tree(delta.dirs_to_scan, true, None)
    .await;

  let peak = max_seen.load(Ordering::SeqCst);
  assert!(
    (8..=64).contains(&peak),
    "expected JoinSet async ignored concurrency in 8..=64, got {peak}"
  );

  let (files, _) = harness.collect_time_info_entries();
  assert!(matches!(
    find_entry(&files, &root.join("keep-1.js")),
    Some(TimeInfoEntry::Entry { .. })
  ));
  assert!(find_entry(&files, &root.join("skip-0.tmp")).is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn eacces_0o111_directory_does_not_enter_absent_recovery_state() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();

  let locked = root.join("locked");
  let missing = root.join("missing");
  let ok = root.join("ok");
  let ok_file = ok.join("watched.js");

  fs::create_dir(&locked).expect("create locked dir");
  fs::create_dir(&ok).expect("create ok dir");
  fs::write(&ok_file, "v1").expect("write ok file");
  fs::File::options()
    .write(true)
    .open(&ok_file)
    .expect("open ok file")
    .set_modified(SystemTime::now() - Duration::from_secs(60))
    .expect("set aged mtime");

  let _restore = RestorePermissionsOnDrop(locked.clone(), 0o700);
  fs::set_permissions(&locked, fs::Permissions::from_mode(0o111)).expect("chmod 0o111");
  if fs::read_dir(&locked).is_ok() {
    return;
  }

  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let locked_p = intern(&locked);
  let missing_p = intern(&missing);
  let delta = harness
    .update(
      (vec![], vec![]),
      (vec![locked_p.clone(), missing_p.clone()], vec![]),
      (vec![], vec![]),
      SystemTime::now(),
    )
    .await
    .expect("register locked and missing dirs");
  let _ = harness
    .scan_directory_tree(delta.dirs_to_scan, true, None)
    .await;

  assert!(harness.is_absent_dir(&missing_p));
  assert!(!harness.is_absent_dir(&locked_p));

  tokio::time::sleep(Duration::from_millis(50)).await;

  let (tx, mut rx) = mpsc::unbounded_channel();
  let capture = Capture(tx);
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: false,
      poll_interval: None,
      aggregate_timeout: Some(20),
    },
    FsWatcherIgnored::None,
  );
  // Watch the readable parent `root` so Linux per-directory `inotify` succeeds
  // while tree scanning descends into `root/locked` (`0o111`) and hits `EACCES`.
  watcher
    .watch(
      (vec![intern(&ok_file)].into_iter(), std::iter::empty()),
      (vec![intern(&root)].into_iter(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(capture.clone()),
      Box::new(capture),
    )
    .await;

  tokio::time::sleep(Duration::from_millis(50)).await;
  fs::write(&ok_file, "v2").expect("edit ok file");

  let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  loop {
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    let changed = tokio::time::timeout(remaining, rx.recv())
      .await
      .expect("timed out waiting for change event")
      .expect("watcher channel closed")
      .expect("unexpected watch error");
    if changed.contains(ok_file.as_str()) {
      break;
    }
  }

  watcher.close().await.expect("close watcher");
}

#[cfg(unix)]
#[derive(Clone)]
struct RawEventCapture(mpsc::UnboundedSender<Result<String, String>>);

#[cfg(unix)]
impl EventAggregateHandler for RawEventCapture {
  fn on_event_handle(&self, _: FxHashSet<String>, _: FxHashSet<String>) {}

  fn on_error(&self, error: rspack_error::Error) {
    let _ = self.0.send(Err(error.to_string()));
  }
}

#[cfg(unix)]
impl EventHandler for RawEventCapture {
  fn on_change(&self, path: String) -> rspack_error::Result<()> {
    let _ = self.0.send(Ok(path));
    Ok(())
  }
}

#[cfg(unix)]
async fn recv_raw_until(
  rx: &mut mpsc::UnboundedReceiver<Result<String, String>>,
  target: &str,
) -> String {
  let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  loop {
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    let next = tokio::time::timeout(remaining, rx.recv())
      .await
      .expect("timed out waiting for raw event")
      .expect("raw watcher channel closed")
      .expect("unexpected watch error");
    if next == target {
      return next;
    }
  }
}

#[cfg(unix)]
#[tokio::test]
async fn unreadable_0o111_directory_recovers_after_chmod_0o700() {
  use std::os::unix::fs::DirBuilderExt;

  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();

  let probe = root.join("probe");
  fs::DirBuilder::new()
    .mode(0o111)
    .create(&probe)
    .expect("create probe dir");
  let _restore_probe = RestorePermissionsOnDrop(probe.clone(), 0o700);
  if fs::read_dir(&probe).is_ok() {
    return;
  }

  let dir = root.join("generated");
  let file = dir.join("entry.js");
  let marker = root.join("marker");

  let (tx, mut rx) = mpsc::unbounded_channel();
  let capture = RawEventCapture(tx);
  let watcher = FsWatcher::new(Default::default(), FsWatcherIgnored::None);
  watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (std::iter::once(intern(&dir)), std::iter::empty()),
      (std::iter::once(intern(&marker)), std::iter::empty()),
      SystemTime::now(),
      Box::new(capture.clone()),
      Box::new(capture),
    )
    .await;

  let _restore_dir = RestorePermissionsOnDrop(dir.clone(), 0o700);
  fs::DirBuilder::new()
    .mode(0o111)
    .create(&dir)
    .expect("create 0o111 dir");
  assert_eq!(
    fs::read_dir(&dir).unwrap_err().kind(),
    std::io::ErrorKind::PermissionDenied
  );
  recv_raw_until(&mut rx, dir.as_str()).await;

  fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("chmod 0o700");
  recv_raw_until(&mut rx, dir.as_str()).await;

  fs::write(&file, "export default 1").expect("write entry.js");
  fs::write(&marker, "done").expect("write marker");

  let mut changed = false;
  let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  loop {
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    let next = tokio::time::timeout(remaining, rx.recv())
      .await
      .expect("timed out waiting for marker")
      .expect("raw watcher channel closed")
      .expect("unexpected watch error");
    if next == marker.as_str() {
      break;
    }
    changed |= next == file.as_str();
  }

  let late_deadline = tokio::time::Instant::now() + Duration::from_secs(1);
  while let Ok(Some(next)) = tokio::time::timeout(
    late_deadline.saturating_duration_since(tokio::time::Instant::now()),
    rx.recv(),
  )
  .await
  {
    let next = next.expect("unexpected watch error");
    changed |= next == file.as_str();
  }

  let (files, _) = watcher.collect_time_info_entries();
  watcher.close().await.expect("close watcher");

  assert!(
    changed,
    "expected raw change event for {} after chmod 0o700",
    file.as_str()
  );
  assert!(
    matches!(find_entry(&files, &file), Some(TimeInfoEntry::Entry { .. })),
    "expected TimeInfoEntry for {} after chmod 0o700",
    file.as_str()
  );
}

#[cfg(unix)]
#[tokio::test]
async fn unreadable_0o111_directory_rescans_existing_files_after_chmod_0o700() {
  use notify::{
    Event, EventKind,
    event::{CreateKind, MetadataKind, ModifyKind},
  };
  use rspack_watcher::testing::DirectoryAnalyzer;

  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();

  let generated = root.join("generated");
  let pre = generated.join("pre.js");

  let mut analyzer = DirectoryAnalyzer::default();
  analyzer
    .register_and_scan_context(intern(&generated), SystemTime::now())
    .await
    .expect("register missing context");

  fs::create_dir(&generated).expect("create generated dir");
  fs::write(&pre, "export default 'pre';").expect("write pre.js");
  let _restore_generated = RestorePermissionsOnDrop(generated.clone(), 0o700);
  fs::set_permissions(&generated, fs::Permissions::from_mode(0o111)).expect("chmod 0o111");
  if fs::read_dir(&generated).is_ok() {
    return;
  }

  analyzer.on_native_event(
    Event::new(EventKind::Create(CreateKind::Folder))
      .add_path(generated.as_std_path().to_path_buf()),
  );
  let _ = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
    .await
    .expect("timed out waiting for created 0o111 directory batch");

  let (files_before, _) = analyzer.collect_time_info_entries();
  assert!(
    find_entry(&files_before, &pre).is_none(),
    "pre.js should not be readable while directory is 0o111"
  );

  fs::set_permissions(&generated, fs::Permissions::from_mode(0o700)).expect("chmod 0o700");
  analyzer.on_native_event(
    Event::new(EventKind::Modify(ModifyKind::Metadata(
      MetadataKind::Permissions,
    )))
    .add_path(generated.as_std_path().to_path_buf()),
  );
  let batch = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
    .await
    .expect("timed out waiting for chmod recovery batch");

  let (files_after, _) = analyzer.collect_time_info_entries();
  assert!(
    matches!(
      find_entry(&files_after, &pre),
      Some(TimeInfoEntry::Entry { .. })
    ),
    "expected rescan after chmod 0o700 to discover {}",
    pre.as_str()
  );
  assert!(
    batch.raw.iter().any(|(path, _)| path == &intern(&pre)),
    "expected chmod 0o700 recovery batch to emit raw event for {}",
    pre.as_str()
  );
}

#[cfg(unix)]
#[tokio::test]
async fn independently_watched_unreadable_0o111_directory_recovers_after_chmod_0o700() {
  use std::os::unix::fs::DirBuilderExt;

  #[derive(Clone)]
  struct TolerantRawCapture(mpsc::UnboundedSender<String>);

  impl EventAggregateHandler for TolerantRawCapture {
    fn on_event_handle(&self, _: FxHashSet<String>, _: FxHashSet<String>) {}

    fn on_error(&self, _: rspack_error::Error) {}
  }

  impl EventHandler for TolerantRawCapture {
    fn on_change(&self, path: String) -> rspack_error::Result<()> {
      let _ = self.0.send(path);
      Ok(())
    }
  }

  async fn recv_path_until(rx: &mut mpsc::UnboundedReceiver<String>, target: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
      let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
      let next = tokio::time::timeout(remaining, rx.recv())
        .await
        .expect("timed out waiting for raw event")
        .expect("raw watcher channel closed");
      if next == target {
        return;
      }
    }
  }

  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();

  let probe = root.join("probe");
  fs::DirBuilder::new()
    .mode(0o111)
    .create(&probe)
    .expect("create probe dir");
  let _restore_probe = RestorePermissionsOnDrop(probe.clone(), 0o700);
  if fs::read_dir(&probe).is_ok() {
    return;
  }

  let isolated_parent = root.join("isolated");
  let dir = isolated_parent.join("generated");
  let pre = dir.join("pre.js");
  let after = dir.join("after.js");
  let marker_dir = root.join("markers");
  let marker = marker_dir.join("marker");

  fs::create_dir_all(&dir).expect("create isolated generated dir");
  fs::create_dir_all(&marker_dir).expect("create marker dir");
  fs::write(&pre, "export default 'pre';").expect("write pre.js");
  let _restore_dir = RestorePermissionsOnDrop(dir.clone(), 0o700);
  fs::set_permissions(&dir, fs::Permissions::from_mode(0o111)).expect("chmod 0o111");
  assert_eq!(
    fs::read_dir(&dir).unwrap_err().kind(),
    std::io::ErrorKind::PermissionDenied
  );

  let (tx, mut rx) = mpsc::unbounded_channel();
  let capture = TolerantRawCapture(tx);
  let watcher = FsWatcher::new(Default::default(), FsWatcherIgnored::None);
  watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (std::iter::once(intern(&dir)), std::iter::empty()),
      (std::iter::once(intern(&marker)), std::iter::empty()),
      SystemTime::now(),
      Box::new(capture.clone()),
      Box::new(capture),
    )
    .await;

  let (files_before, _) = watcher.collect_time_info_entries();
  assert!(
    find_entry(&files_before, &pre).is_none(),
    "pre.js should not be readable while directory is 0o111"
  );

  fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("chmod 0o700");
  recv_path_until(&mut rx, pre.as_str()).await;

  fs::write(&after, "export default 'after';").expect("write after.js");
  fs::write(&marker, "done").expect("write marker");

  let mut saw_after = false;
  let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  loop {
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    let next = tokio::time::timeout(remaining, rx.recv())
      .await
      .expect("timed out waiting for marker")
      .expect("raw watcher channel closed");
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
    saw_after |= next == after.as_str();
  }

  let (files_after, _) = watcher.collect_time_info_entries();
  watcher.close().await.expect("close watcher");

  assert!(
    saw_after,
    "expected raw change event for {} after chmod 0o700",
    after.as_str()
  );
  assert!(
    matches!(
      find_entry(&files_after, &pre),
      Some(TimeInfoEntry::Entry { .. })
    ),
    "expected TimeInfoEntry for {} after chmod 0o700",
    pre.as_str()
  );
  assert!(
    matches!(
      find_entry(&files_after, &after),
      Some(TimeInfoEntry::Entry { .. })
    ),
    "expected TimeInfoEntry for {} after chmod 0o700",
    after.as_str()
  );
}

#[cfg(unix)]
#[tokio::test]
async fn sweep_missing_ancestors_does_not_remove_permission_denied_sibling() {
  use notify::{Event, EventKind, event::RemoveKind};
  use rspack_watcher::{FsEventKind, testing::DirectoryAnalyzer};

  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();

  let probe_parent = root.join("probe_noexec");
  let probe_child = probe_parent.join("child");
  fs::create_dir_all(&probe_child).expect("create probe dirs");
  let _restore_probe = RestorePermissionsOnDrop(probe_parent.clone(), 0o700);
  fs::set_permissions(&probe_parent, fs::Permissions::from_mode(0o600)).expect("chmod 0o600");
  if fs::metadata(&probe_child).is_ok() {
    return;
  }

  let noexec = root.join("noexec");
  let mid = noexec.join("mid");
  let gone_leaf = mid.join("gone_leaf");
  let sibling = mid.join("sibling");
  let keep = sibling.join("keep.js");
  fs::create_dir_all(&gone_leaf).expect("create gone_leaf");
  fs::create_dir_all(&sibling).expect("create sibling");
  fs::write(&keep, "export default 'keep';").expect("write keep.js");

  let mut analyzer = DirectoryAnalyzer::default();
  analyzer
    .register_and_scan_context(intern(&gone_leaf), SystemTime::now())
    .await
    .expect("register gone_leaf");
  analyzer
    .register_and_scan_context(intern(&sibling), SystemTime::now())
    .await
    .expect("register sibling");

  let (files_before, _) = analyzer.collect_time_info_entries();
  assert!(
    matches!(
      find_entry(&files_before, &keep),
      Some(TimeInfoEntry::Entry { .. })
    ),
    "expected TimeInfoEntry for {} before sweep",
    keep.as_str()
  );

  fs::remove_dir(&gone_leaf).expect("remove gone_leaf");
  let _restore_noexec = RestorePermissionsOnDrop(noexec.clone(), 0o700);
  fs::set_permissions(&noexec, fs::Permissions::from_mode(0o600)).expect("chmod noexec 0o600");

  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::Folder))
      .add_path(gone_leaf.as_std_path().to_path_buf()),
  );
  let batch = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
    .await
    .expect("timed out waiting for gone_leaf removal batch");

  let sibling_p = intern(&sibling);
  let keep_p = intern(&keep);
  assert!(
    !batch
      .raw
      .iter()
      .any(|(path, kind)| (*path == sibling_p || *path == keep_p) && *kind == FsEventKind::Remove),
    "unexpected raw removal for permission-denied sibling: {:?}",
    batch.raw
  );
  assert!(
    !batch
      .dependencies
      .iter()
      .any(|(path, kind)| (*path == sibling_p || *path == keep_p) && *kind == FsEventKind::Remove),
    "unexpected dependency removal for permission-denied sibling: {:?}",
    batch.dependencies
  );

  let (files_after, _) = analyzer.collect_time_info_entries();
  assert!(
    matches!(
      find_entry(&files_after, &keep),
      Some(TimeInfoEntry::Entry { .. })
    ),
    "expected TimeInfoEntry for {} to remain after sweep",
    keep.as_str()
  );
}
