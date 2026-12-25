use std::{
  fs,
  sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
  },
  time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use notify::{
  Event, EventKind,
  event::{CreateKind, DataChange, MetadataKind, ModifyKind},
};
use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsEventKind, FsWatcher, FsWatcherIgnored, TimeInfoEntry,
  testing::{DirectoryAnalyzer, watcher_counts},
};
use tokio::sync::Notify;

#[derive(Clone, Default)]
struct EventRecorder(Arc<Mutex<Vec<String>>>);

impl EventAggregateHandler for EventRecorder {
  fn on_event_handle(&self, changed: FxHashSet<String>, _: FxHashSet<String>) {
    self.0.lock().expect("lock recorder").extend(changed);
  }
}

impl EventHandler for EventRecorder {}

impl EventRecorder {
  fn clear(&self) {
    self.0.lock().expect("lock recorder").clear();
  }

  fn has_changed(&self, path: &Path) -> bool {
    self
      .0
      .lock()
      .expect("lock recorder")
      .iter()
      .any(|entry| Path::new(entry) == path)
  }
}

fn intern(path: impl AsRef<Path>) -> InternedPath {
  InternedPath::from(path.as_ref())
}

fn write_file_with_mtime(path: &Path, mtime: SystemTime) {
  fs::File::create(path)
    .expect("create file")
    .set_modified(mtime)
    .expect("set mtime");
}

fn set_dir_mtime(path: &Path, mtime: SystemTime) {
  let mut options = fs::File::options();
  #[cfg(windows)]
  {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    options.write(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
  }
  #[cfg(not(windows))]
  options.read(true);
  options
    .open(path)
    .expect("open directory for mtime")
    .set_modified(mtime)
    .expect("set directory mtime");
}

async fn wait_until(mut predicate: impl FnMut() -> bool) {
  let deadline = Instant::now() + Duration::from_secs(5);
  while !predicate() {
    assert!(Instant::now() < deadline, "timed out waiting for condition");
    tokio::time::sleep(Duration::from_millis(15)).await;
  }
}

#[tokio::test]
async fn aged_duplicate_file_event_does_not_mark_directory_outdated_on_attach() {
  let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let src = root.join("src");
  let watched_file = src.join("ready.js");
  let sibling_file = src.join("sibling.js");
  let sentinel = root.join("sentinel.js");
  fs::create_dir(&src).expect("create src");
  write_file_with_mtime(&watched_file, old);
  write_file_with_mtime(&sibling_file, old);
  write_file_with_mtime(&sentinel, old);
  set_dir_mtime(&src, old);

  let watcher = FsWatcher::new(Default::default(), Default::default());
  let recorder = EventRecorder::default();
  watcher
    .watch(
      (
        [intern(&watched_file), intern(&sentinel)].into_iter(),
        std::iter::empty(),
      ),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;
  wait_until(|| {
    let (files, _) = watcher.collect_time_info_entries();
    files
      .iter()
      .any(|(name, e)| Path::new(name) == watched_file && matches!(e, TimeInfoEntry::Entry { .. }))
  })
  .await;
  tokio::time::sleep(Duration::from_millis(80)).await;

  let since = SystemTime::now();
  tokio::time::sleep(Duration::from_millis(40)).await;
  recorder.clear();

  watcher.trigger_event(&intern(&watched_file), FsEventKind::Change);
  watcher.trigger_event(&intern(&sibling_file), FsEventKind::Change);
  write_file_with_mtime(&sentinel, old + Duration::from_secs(10));
  watcher.trigger_event(&intern(&sentinel), FsEventKind::Change);
  wait_until(|| recorder.has_changed(&sentinel)).await;
  tokio::time::sleep(Duration::from_millis(80)).await;
  recorder.clear();

  watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (std::iter::once(intern(&src)), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      since,
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;
  write_file_with_mtime(&sentinel, old + Duration::from_secs(20));
  watcher.trigger_event(&intern(&sentinel), FsEventKind::Change);
  wait_until(|| recorder.has_changed(&sentinel)).await;
  tokio::time::sleep(Duration::from_millis(80)).await;

  assert!(
    !recorder.has_changed(&src),
    "aged duplicate events must not advance last_watch_event and mark directory outdated on attach"
  );

  watcher
    .watch(
      (
        std::iter::empty(),
        [intern(&watched_file), intern(&sentinel)].into_iter(),
      ),
      (std::iter::empty(), std::iter::once(intern(&src))),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn aged_unchanged_directory_metadata_event_is_suppressed() {
  let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let dir = root.join("src");
  fs::create_dir(&dir).expect("create src");
  set_dir_mtime(&dir, old);

  let mut analyzer = DirectoryAnalyzer::default();
  analyzer
    .update(
      (vec![], vec![]),
      (vec![intern(&dir)], vec![]),
      (vec![], vec![]),
    )
    .await
    .expect("register src context");

  analyzer.on_native_event(
    Event::new(EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)))
      .add_path(dir.as_std_path().to_path_buf()),
  );
  assert!(
    tokio::time::timeout(Duration::from_millis(150), analyzer.next_events())
      .await
      .is_err(),
    "aged directory metadata replay with unchanged mtime must be suppressed"
  );

  let updated = old + Duration::from_secs(60);
  set_dir_mtime(&dir, updated);
  analyzer.on_native_event(
    Event::new(EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)))
      .add_path(dir.as_std_path().to_path_buf()),
  );
  let events = tokio::time::timeout(Duration::from_secs(5), analyzer.next_events())
    .await
    .expect("directory metadata event with changed mtime must still notify");
  assert!(events.contains(&(intern(&dir), FsEventKind::Change)));
}

#[tokio::test]
async fn attach_to_watched_directory_does_not_suppress_queued_self_metadata_change() {
  let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let dir = root.join("src");
  fs::create_dir(&dir).expect("create src");
  set_dir_mtime(&dir, old);

  let mut analyzer = DirectoryAnalyzer::default();
  analyzer
    .register_and_scan_context(intern(&dir), SystemTime::now())
    .await
    .expect("register src context");

  let updated = old + Duration::from_secs(30);
  set_dir_mtime(&dir, updated);

  // Attaching another subscription to the already-watched directory with a recent start time
  // must not advance the shared dir_mtime baseline and swallow the queued self Change.
  let trailing = InternedPath::from(format!("{dir}/"));
  analyzer
    .update((vec![], vec![]), (vec![trailing], vec![]), (vec![], vec![]))
    .await
    .expect("attach trailing-slash alias");

  analyzer.on_native_event(
    Event::new(EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)))
      .add_path(dir.as_std_path().to_path_buf()),
  );
  let events = tokio::time::timeout(Duration::from_secs(5), analyzer.next_events())
    .await
    .expect("queued self metadata change must still notify existing subscribers");
  assert!(events.contains(&(intern(&dir), FsEventKind::Change)));
}

#[tokio::test]
async fn initial_scan_does_not_regress_live_directory_mtime_baseline() {
  let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let dir = root.join("src");
  let gate = dir.join("gate");
  fs::create_dir(&dir).expect("create src");
  write_file_with_mtime(&gate, old);
  set_dir_mtime(&dir, old);

  let entered = Arc::new(Notify::new());
  let release = Arc::new(Notify::new());
  let paused_once = Arc::new(AtomicBool::new(false));
  let entered_cb = Arc::clone(&entered);
  let release_cb = Arc::clone(&release);
  let paused_cb = Arc::clone(&paused_once);
  let gate_str = gate.as_str().to_owned();
  let ignored = FsWatcherIgnored::Function(Arc::new(move |path: String| {
    let entered = Arc::clone(&entered_cb);
    let release = Arc::clone(&release_cb);
    let pause = path == gate_str && !paused_cb.swap(true, Ordering::SeqCst);
    Box::pin(async move {
      if pause {
        entered.notify_one();
        release.notified().await;
      }
      false
    })
  }));

  let mut analyzer = DirectoryAnalyzer::with_options(ignored, false);
  let dir_p = intern(&dir);
  let dir_std = dir.as_std_path().to_path_buf();

  let updated = old + Duration::from_secs(30);
  let scan_fut = analyzer.register_and_scan_context(dir_p.clone(), SystemTime::now());
  let drive_live_update = async {
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
      .await
      .expect("initial scan should pause at ignored gate");
    set_dir_mtime(&dir, updated);
    analyzer.on_native_event(
      Event::new(EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)))
        .add_path(dir_std.clone()),
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    release.notify_one();
  };
  let (initial_changed, ()) = tokio::join!(scan_fut, drive_live_update);
  let initial_changed = initial_changed.expect("initial scan should succeed");
  assert!(
    initial_changed.contains(&dir_p),
    "live self Change during initial scan should be emitted: {initial_changed:?}"
  );

  // Replaying the already-reported aged mtime after the initial scan finishes must be suppressed.
  analyzer.on_native_event(
    Event::new(EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any))).add_path(dir_std),
  );
  assert!(
    tokio::time::timeout(Duration::from_millis(150), analyzer.next_events())
      .await
      .is_err(),
    "initial scan must not overwrite live dir_mtime back to the older scanned value"
  );
}

#[tokio::test]
async fn deduplicated_live_stat_prevents_stale_incremental_scan_removal() {
  let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let dir = root.join("src");
  let target = dir.join("entry.js");
  let gate = dir.join("gate");
  let probe = dir.join("probe.js");
  let backup = root.join("entry.bak");
  fs::create_dir(&dir).expect("create src");
  write_file_with_mtime(&target, old);
  write_file_with_mtime(&gate, old);
  write_file_with_mtime(&probe, old);
  set_dir_mtime(&dir, old);

  let arm_pause = Arc::new(AtomicBool::new(false));
  let entered = Arc::new(Notify::new());
  let release = Arc::new(Notify::new());
  let arm_cb = Arc::clone(&arm_pause);
  let entered_cb = Arc::clone(&entered);
  let release_cb = Arc::clone(&release);
  let gate_str = gate.as_str().to_owned();
  let ignored = FsWatcherIgnored::Function(Arc::new(move |path: String| {
    let entered = Arc::clone(&entered_cb);
    let release = Arc::clone(&release_cb);
    let pause = path == gate_str && arm_cb.swap(false, Ordering::SeqCst);
    Box::pin(async move {
      if pause {
        entered.notify_one();
        release.notified().await;
      }
      false
    })
  }));

  let mut analyzer = DirectoryAnalyzer::with_options(ignored, false);
  let dir_p = intern(&dir);
  let target_p = intern(&target);
  let probe_p = intern(&probe);
  analyzer
    .register_and_scan_context(dir_p.clone(), SystemTime::now())
    .await
    .expect("register src context");
  analyzer
    .update(
      (vec![target_p.clone(), probe_p.clone()], vec![]),
      (vec![], vec![]),
      (vec![], vec![]),
    )
    .await
    .expect("watch entry.js and probe.js");

  // Temporarily hide entry.js so a single incremental scan's read_dir omits it, then pause on gate.
  fs::rename(&target, &backup).expect("temporarily move entry.js away");
  arm_pause.store(true, Ordering::SeqCst);
  analyzer.on_native_event(
    Event::new(EventKind::Create(CreateKind::Folder)).add_path(dir.as_std_path().to_path_buf()),
  );
  tokio::time::timeout(Duration::from_secs(5), entered.notified())
    .await
    .expect("incremental scan should pause at ignored gate");

  // Restore entry.js with the exact same aged mtime and deliver a live event that deduplicates,
  // followed by a probe edit so we deterministically wait until target's live stat has finished.
  fs::rename(&backup, &target).expect("restore entry.js");
  analyzer.on_native_event(
    Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)))
      .add_path(target.as_std_path().to_path_buf()),
  );
  write_file_with_mtime(&probe, old + Duration::from_secs(60));
  analyzer.on_native_event(
    Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)))
      .add_path(probe.as_std_path().to_path_buf()),
  );
  let probe_events = tokio::time::timeout(Duration::from_secs(5), analyzer.next_events())
    .await
    .expect("probe edit should confirm target live stat completed");
  assert!(probe_events.contains(&(probe_p, FsEventKind::Change)));

  release.notify_one();
  let scan_events = tokio::time::timeout(Duration::from_secs(5), analyzer.next_events())
    .await
    .expect("paused incremental scan should complete");
  assert!(
    !scan_events
      .iter()
      .any(|(path, kind)| path == &target_p && *kind == FsEventKind::Remove),
    "stale incremental scan must not emit a false Remove after deduplicated live stat: {scan_events:?}"
  );
  let (files, _) = analyzer.collect_time_info_entries();
  assert!(
    files.iter().any(|(name, entry)| {
      Path::new(name) == target && matches!(entry, TimeInfoEntry::Entry { .. })
    }),
    "entry.js timestamp must remain recorded after stale scan finishes: {files:?}"
  );
}
