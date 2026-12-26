#![cfg(unix)]

use std::{
  fs,
  sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
  },
  time::{Duration, SystemTime},
};

use notify::{
  Event, EventKind,
  event::{CreateKind, RemoveKind},
};
use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path, Utf8PathBuf};
use rspack_watcher::{
  FsEventKind, FsWatcherIgnored, TimeInfoEntries, TimeInfoEntry,
  testing::{AnalyzedEvents, DirectoryAnalyzer, setup_test_fs_accuracy},
};
use tokio::{
  sync::Notify,
  time::{Instant, sleep, timeout},
};

pub(crate) fn intern(path: impl AsRef<Path>) -> InternedPath {
  InternedPath::from(path.as_ref())
}

pub(crate) fn temp_root() -> (tempfile::TempDir, Utf8PathBuf) {
  setup_test_fs_accuracy();
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  (tmp, root)
}

pub(crate) fn future() -> SystemTime {
  SystemTime::now() + Duration::from_secs(60)
}

pub(crate) fn write_file(path: &Path, content: &str) {
  if let Some(parent) = path.parent() {
    fs::create_dir_all(parent).expect("create parent");
  }
  fs::write(path, content).expect("write file");
}

pub(crate) fn age(path: &Path) {
  fs::File::open(path)
    .expect("open path")
    .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(123))
    .expect("set aged mtime");
}

pub(crate) fn ev(kind: EventKind, path: &Path) -> Event {
  Event::new(kind).add_path(path.as_std_path().to_path_buf())
}

pub(crate) fn rm_file(path: &Path) -> Event {
  ev(EventKind::Remove(RemoveKind::File), path)
}

pub(crate) fn rm_dir(path: &Path) -> Event {
  ev(EventKind::Remove(RemoveKind::Folder), path)
}

pub(crate) fn mk_any(path: &Path) -> Event {
  ev(EventKind::Create(CreateKind::Any), path)
}

pub(crate) fn mk_dir(path: &Path) -> Event {
  ev(EventKind::Create(CreateKind::Folder), path)
}

pub(crate) async fn wait_until(mut predicate: impl FnMut() -> bool, label: &str) {
  let deadline = Instant::now() + Duration::from_secs(5);
  while !predicate() {
    assert!(Instant::now() < deadline, "timed out waiting for {label}");
    sleep(Duration::from_millis(10)).await;
  }
}

pub(crate) async fn wait_gate(notify: &Notify, label: &str) {
  timeout(Duration::from_secs(5), notify.notified())
    .await
    .expect(label);
}

pub(crate) fn snapshot_entry(entries: &TimeInfoEntries, path: &Path) -> Option<TimeInfoEntry> {
  entries
    .iter()
    .rev()
    .find(|(name, _)| Path::new(name) == path)
    .map(|(_, entry)| entry.clone())
}

pub(crate) fn is_present(entries: &TimeInfoEntries, path: &Path) -> bool {
  matches!(snapshot_entry(entries, path), Some(e) if !matches!(e, TimeInfoEntry::Null))
}

pub(crate) fn dir_safe_time_of(analyzer: &DirectoryAnalyzer, path: &Path) -> u64 {
  match snapshot_entry(&analyzer.collect_time_info_entries().1, path) {
    Some(TimeInfoEntry::OnlySafeTimeEntry { safe_time }) => safe_time,
    other => panic!("expected OnlySafeTimeEntry for {path}, got {other:?}"),
  }
}

pub(crate) fn file_safe_time_of(analyzer: &DirectoryAnalyzer, path: &Path) -> u64 {
  match snapshot_entry(&analyzer.collect_time_info_entries().0, path) {
    Some(TimeInfoEntry::Entry { safe_time, .. }) => safe_time,
    other => panic!("expected Entry for {path}, got {other:?}"),
  }
}

pub(crate) async fn watch_and_scan(
  analyzer: &mut DirectoryAnalyzer,
  files: &[InternedPath],
  dirs: &[InternedPath],
  start_time: SystemTime,
) {
  analyzer
    .update(
      (files.to_vec(), Vec::new()),
      (dirs.to_vec(), Vec::new()),
      Default::default(),
    )
    .await
    .expect("watch update");
  analyzer.scan(start_time);
  wait_until(|| analyzer.is_idle(), "initial scans to settle").await;
  let _ = analyzer.drain_events();
}

pub(crate) async fn start_gated_watch(
  gate_target: &Path,
  files: &[InternedPath],
  dirs: &[InternedPath],
  start_time: SystemTime,
) -> (DirectoryAnalyzer, Arc<AtomicBool>, Arc<Notify>, Arc<Notify>) {
  let entered = Arc::new(Notify::new());
  let release = Arc::new(Notify::new());
  let armed = Arc::new(AtomicBool::new(false));
  let hit = Arc::new(AtomicBool::new(false));
  let target = gate_target.to_string();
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
  let mut analyzer = DirectoryAnalyzer::with_options(ignored, false);
  watch_and_scan(&mut analyzer, files, dirs, start_time).await;
  (analyzer, armed, entered, release)
}

pub(crate) fn has_dep(batches: &[AnalyzedEvents], path: &InternedPath, kind: FsEventKind) -> bool {
  batches
    .iter()
    .any(|batch| batch.dependencies.contains(&(path.clone(), kind)))
}
