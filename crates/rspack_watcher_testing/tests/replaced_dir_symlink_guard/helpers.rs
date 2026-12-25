#![cfg(unix)]

use std::{
  sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
  },
  time::{Duration, SystemTime},
};

use rspack_paths::{InternedPath, Utf8Path as Path};
use rspack_watcher::{
  FsEventKind, FsWatcherIgnored, TimeInfoEntries, TimeInfoEntry,
  testing::{AnalyzedEvents, DirectoryAnalyzer},
};
use tokio::{
  sync::Notify,
  time::{Instant, sleep},
};

pub(crate) fn intern(path: impl AsRef<Path>) -> InternedPath {
  InternedPath::from(path.as_ref())
}

pub(crate) async fn wait_until(mut predicate: impl FnMut() -> bool, label: &str) {
  let deadline = Instant::now() + Duration::from_secs(5);
  while !predicate() {
    assert!(Instant::now() < deadline, "timed out waiting for {label}");
    sleep(Duration::from_millis(10)).await;
  }
}

pub(crate) fn snapshot_entry(entries: &TimeInfoEntries, path: &Path) -> Option<TimeInfoEntry> {
  entries
    .iter()
    .rev()
    .find(|(name, _)| Path::new(name) == path)
    .map(|(_, entry)| entry.clone())
}

pub(crate) fn is_present(entries: &TimeInfoEntries, path: &Path) -> bool {
  matches!(
    snapshot_entry(entries, path),
    Some(entry) if !matches!(entry, TimeInfoEntry::Null)
  )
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

fn gated_first_ignored(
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
  let (ignored, armed, entered, release) = gated_first_ignored(gate_target);
  let mut analyzer = DirectoryAnalyzer::with_options(ignored, false);
  watch_and_scan(&mut analyzer, files, dirs, start_time).await;
  (analyzer, armed, entered, release)
}

pub(crate) fn has_dep(batches: &[AnalyzedEvents], path: &InternedPath, kind: FsEventKind) -> bool {
  batches
    .iter()
    .any(|batch| batch.dependencies.contains(&(path.clone(), kind)))
}
