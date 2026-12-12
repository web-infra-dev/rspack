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
use rspack_util::{fx_hash::FxHashSet, time::system_time_to_millis};
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
  TimeInfoEntries, TimeInfoEntry, testing::inject_native_event,
};
use tokio::sync::Notify;

#[derive(Clone, Default)]
struct BatchRecorder {
  batches: Arc<Mutex<Vec<FxHashSet<String>>>>,
  raw: Arc<Mutex<Vec<String>>>,
}

impl EventAggregateHandler for BatchRecorder {
  fn on_event_handle(&self, changed: FxHashSet<String>, _deleted: FxHashSet<String>) {
    self.batches.lock().expect("lock batches").push(changed);
  }
}

impl EventHandler for BatchRecorder {
  fn on_change(&self, changed_file: String) -> rspack_error::Result<()> {
    self.raw.lock().expect("lock raw").push(changed_file);
    Ok(())
  }
}

struct ExplicitGate {
  released: AtomicBool,
  notify: Notify,
}

impl ExplicitGate {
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

struct ReleaseOnDrop(Arc<ExplicitGate>);

impl Drop for ReleaseOnDrop {
  fn drop(&mut self) {
    self.0.release();
  }
}

fn intern(path: impl AsRef<Path>) -> InternedPath {
  InternedPath::from(path.as_ref())
}

fn write_with_mtime(path: &Path, content: &str, mtime: SystemTime) {
  fs::write(path, content).expect("write file");
  fs::File::options()
    .write(true)
    .open(path)
    .expect("open file for mtime")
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

fn find_entry<'a>(entries: &'a TimeInfoEntries, path: &Path) -> Option<&'a TimeInfoEntry> {
  entries
    .iter()
    .find(|(candidate, _)| candidate == path.as_str())
    .map(|(_, entry)| entry)
}

fn pause_scan_on(path: &Path) -> (FsWatcherIgnored, Arc<Notify>, Arc<ExplicitGate>) {
  let entered = Arc::new(Notify::new());
  let gate = ExplicitGate::new();
  let fired = Arc::new(AtomicBool::new(false));
  let target = path.as_str().to_owned();
  let entered_cb = Arc::clone(&entered);
  let gate_cb = Arc::clone(&gate);
  let ignored = FsWatcherIgnored::Function(Arc::new(move |candidate: String| {
    let pause = candidate == target && !fired.swap(true, Ordering::SeqCst);
    let entered = Arc::clone(&entered_cb);
    let gate = Arc::clone(&gate_cb);
    Box::pin(async move {
      if pause {
        entered.notify_one();
        gate.wait().await;
      }
      false
    })
  }));
  (ignored, entered, gate)
}

#[tokio::test]
async fn pre_scan_aged_file_disk_event_is_suppressed_after_initial_scan_commits() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let index = root.join("index.js");
  let foo = root.join("foo.js");
  let gate_file = root.join("gate.js");
  let old_mtime = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let old_ms = system_time_to_millis(old_mtime);
  write_with_mtime(&index, "import { v } from './foo';\nv;\n", old_mtime);
  write_with_mtime(&foo, "export const v = 'foo';\n", old_mtime);
  write_with_mtime(&gate_file, "// gate", old_mtime);

  let (ignored, entered, gate) = pause_scan_on(&gate_file);
  let release_gate = ReleaseOnDrop(Arc::clone(&gate));
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(40),
      follow_symlinks: false,
      ..Default::default()
    },
    ignored,
  );
  let recorder = BatchRecorder::default();
  let start_time = SystemTime::now();
  let start_ms = system_time_to_millis(start_time);

  let watch_fut = watcher.watch(
    (
      vec![intern(&index), intern(&foo)].into_iter(),
      std::iter::empty(),
    ),
    (std::iter::empty(), std::iter::empty()),
    (std::iter::empty(), std::iter::empty()),
    start_time,
    Box::new(recorder.clone()),
    Box::new(recorder.clone()),
  );

  let deliver_stale_during_scan = async {
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
      .await
      .expect("initial scan should pause at gate_file");
    // Deliver delayed OS events for `index.js` before initial scan commits `dw.files`.
    for kind in [
      EventKind::Create(CreateKind::File),
      EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)),
      EventKind::Modify(ModifyKind::Data(DataChange::Content)),
    ] {
      inject_native_event(
        &watcher,
        Event::new(kind).add_path(index.as_std_path().to_path_buf()),
      );
    }
    tokio::time::sleep(Duration::from_millis(30)).await;
    drop(release_gate);
  };
  tokio::join!(watch_fut, deliver_stale_during_scan);

  // Trigger a genuine edit to `foo.js`; the aggregated batch must only report `foo.js`.
  fs::write(&foo, "export const v = 'fooo';\n").expect("edit foo");
  inject_native_event(
    &watcher,
    Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)))
      .add_path(foo.as_std_path().to_path_buf()),
  );

  let deadline = Instant::now() + Duration::from_secs(5);
  let batch = loop {
    if let Some(first) = recorder
      .batches
      .lock()
      .expect("lock batches")
      .first()
      .cloned()
    {
      break first;
    }
    assert!(
      Instant::now() < deadline,
      "expected aggregated batch for foo.js"
    );
    tokio::time::sleep(Duration::from_millis(10)).await;
  };
  assert_eq!(
    batch,
    FxHashSet::from_iter([foo.as_str().to_owned()]),
    "stale pre-scan disk events for index.js must not leak into step 1 batch"
  );

  let (files, _) = watcher.collect_time_info_entries();
  assert!(
    matches!(
      find_entry(&files, &index),
      Some(TimeInfoEntry::Entry {
        safe_time,
        timestamp,
        ..
      }) if *timestamp == old_ms && *safe_time < start_ms
    ),
    "index.js must retain its initial scanned baseline below start_time, got {files:?}"
  );

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn pre_scan_aged_context_file_disk_event_does_not_emit_file_change() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let ctx = root.join("ctx");
  let inner = ctx.join("inner.js");
  let gate_file = ctx.join("gate.js");
  let old_mtime = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let old_ms = system_time_to_millis(old_mtime);
  fs::create_dir_all(&ctx).expect("create ctx");
  write_with_mtime(&inner, "export default 1;", old_mtime);
  write_with_mtime(&gate_file, "// gate", old_mtime);
  set_dir_mtime(&ctx, old_mtime);

  let (ignored, entered, gate) = pause_scan_on(&gate_file);
  let release_gate = ReleaseOnDrop(Arc::clone(&gate));
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(40),
      follow_symlinks: false,
      ..Default::default()
    },
    ignored,
  );
  let recorder = BatchRecorder::default();
  let start_time = SystemTime::now();
  let start_ms = system_time_to_millis(start_time);

  let watch_fut = watcher.watch(
    (std::iter::empty(), std::iter::empty()),
    (vec![intern(&ctx)].into_iter(), std::iter::empty()),
    (std::iter::empty(), std::iter::empty()),
    start_time,
    Box::new(recorder.clone()),
    Box::new(recorder.clone()),
  );

  let deliver_stale_during_scan = async {
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
      .await
      .expect("initial scan should pause at gate_file");
    inject_native_event(
      &watcher,
      Event::new(EventKind::Create(CreateKind::File)).add_path(inner.as_std_path().to_path_buf()),
    );
    inject_native_event(
      &watcher,
      Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)))
        .add_path(inner.as_std_path().to_path_buf()),
    );
    tokio::time::sleep(Duration::from_millis(30)).await;
    drop(release_gate);
  };
  tokio::join!(watch_fut, deliver_stale_during_scan);

  tokio::time::sleep(Duration::from_millis(80)).await;
  let raw = recorder.raw.lock().expect("lock raw").clone();
  assert!(
    !raw.iter().any(|path| path == inner.as_str()),
    "aged pre-scan context file events must not emit raw changes for inner.js: {raw:?}"
  );
  let (files, _) = watcher.collect_time_info_entries();
  assert!(
    matches!(
      find_entry(&files, &inner),
      Some(TimeInfoEntry::Entry {
        safe_time,
        timestamp,
        ..
      }) if *timestamp == old_ms && *safe_time < start_ms
    ),
    "inner.js must retain initial safe_time below start_time, got {files:?}"
  );

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn real_edit_during_initial_scan_still_reports_after_scan_commits() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let index = root.join("index.js");
  let gate_file = root.join("gate.js");
  let old_mtime = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  write_with_mtime(&index, "v1", old_mtime);
  write_with_mtime(&gate_file, "// gate", old_mtime);

  let (ignored, entered, gate) = pause_scan_on(&gate_file);
  let release_gate = ReleaseOnDrop(Arc::clone(&gate));
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(40),
      follow_symlinks: false,
      ..Default::default()
    },
    ignored,
  );
  let recorder = BatchRecorder::default();
  let start_time = SystemTime::now();

  let watch_fut = watcher.watch(
    (vec![intern(&index)].into_iter(), std::iter::empty()),
    (std::iter::empty(), std::iter::empty()),
    (std::iter::empty(), std::iter::empty()),
    start_time,
    Box::new(recorder.clone()),
    Box::new(recorder.clone()),
  );

  let edit_during_scan = async {
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
      .await
      .expect("initial scan should pause at gate_file");
    fs::write(&index, "v2").expect("edit index during initial scan");
    inject_native_event(
      &watcher,
      Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)))
        .add_path(index.as_std_path().to_path_buf()),
    );
    drop(release_gate);
  };
  tokio::join!(watch_fut, edit_during_scan);

  let deadline = Instant::now() + Duration::from_secs(5);
  let batch = loop {
    if let Some(first) = recorder
      .batches
      .lock()
      .expect("lock batches")
      .first()
      .cloned()
    {
      break first;
    }
    assert!(
      Instant::now() < deadline,
      "expected aggregated batch for real edit"
    );
    tokio::time::sleep(Duration::from_millis(10)).await;
  };
  assert!(
    batch.contains(index.as_str()),
    "real edit during initial scan must still be reported, got {batch:?}"
  );

  watcher.close().await.expect("close watcher");
}
