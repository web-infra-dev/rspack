use std::{
  fs,
  path::{Path, PathBuf},
  sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
  },
  time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use rspack_paths::InternedPath;
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
  TimeInfoEntries, TimeInfoEntry, testing::watcher_counts,
};
use tokio::sync::Notify;

#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<String>>>);

impl Recorder {
  fn clear(&self) {
    self.0.lock().expect("lock recorder").clear();
  }

  fn contains(&self, path: &Path) -> bool {
    let target = path.to_string_lossy();
    self
      .0
      .lock()
      .expect("lock recorder")
      .iter()
      .any(|entry| entry == target.as_ref())
  }
}

impl EventAggregateHandler for Recorder {
  fn on_event_handle(&self, changed: FxHashSet<String>, deleted: FxHashSet<String>) {
    let mut log = self.0.lock().expect("lock recorder");
    log.extend(changed);
    log.extend(deleted);
  }
}

impl EventHandler for Recorder {
  fn on_change(&self, changed_file: String) -> rspack_error::Result<()> {
    self.0.lock().expect("lock recorder").push(changed_file);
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

fn find_entry<'a>(entries: &'a TimeInfoEntries, target: &Path) -> Option<&'a TimeInfoEntry> {
  entries
    .iter()
    .find(|(path, _)| Path::new(path) == target)
    .map(|(_, entry)| entry)
}

fn new_watcher(ignored: FsWatcherIgnored) -> FsWatcher {
  FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(20),
      follow_symlinks: false,
      ..Default::default()
    },
    ignored,
  )
}

fn gate_ignored(gate_target: &Path) -> (FsWatcherIgnored, Arc<Notify>, Arc<ExplicitGate>) {
  let gate_str = gate_target.to_string_lossy().into_owned();
  let entered = Arc::new(Notify::new());
  let gate = ExplicitGate::new();
  let fired = Arc::new(AtomicBool::new(false));

  let entered_cb = Arc::clone(&entered);
  let gate_cb = Arc::clone(&gate);
  let ignored = FsWatcherIgnored::Function(Arc::new(move |path: String| {
    let entered = Arc::clone(&entered_cb);
    let gate = Arc::clone(&gate_cb);
    let fired = Arc::clone(&fired);
    let gate_str = gate_str.clone();
    Box::pin(async move {
      if path == gate_str && !fired.swap(true, Ordering::SeqCst) {
        entered.notify_one();
        gate.wait().await;
      }
      false
    })
  }));
  (ignored, entered, gate)
}

async fn watch_update(
  watcher: &FsWatcher,
  recorder: &Recorder,
  files: (&[PathBuf], &[PathBuf]),
  dirs: (&[PathBuf], &[PathBuf]),
  missing: (&[PathBuf], &[PathBuf]),
) {
  let to_iter = |items: &[PathBuf]| items.iter().map(intern).collect::<Vec<_>>().into_iter();
  watcher
    .watch(
      (to_iter(files.0), to_iter(files.1)),
      (to_iter(dirs.0), to_iter(dirs.1)),
      (to_iter(missing.0), to_iter(missing.1)),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;
}

async fn wait_until(label: &str, mut cond: impl FnMut() -> bool) {
  let deadline = Instant::now() + Duration::from_secs(15);
  while !cond() {
    assert!(Instant::now() < deadline, "timed out waiting for: {label}");
    tokio::time::sleep(Duration::from_millis(15)).await;
  }
}

async fn ensure_os_watch_ready(
  watcher: &FsWatcher,
  recorder: &Recorder,
  probe_file: &Path,
  content: &str,
  base_mtime: SystemTime,
  base_mtime_ms: u64,
) {
  write_with_mtime(probe_file, content, base_mtime - Duration::from_secs(1));
  watch_update(
    watcher,
    recorder,
    (std::slice::from_ref(&probe_file.to_path_buf()), &[]),
    (&[], &[]),
    (&[], &[]),
  )
  .await;

  let deadline = Instant::now() + Duration::from_secs(15);
  let mut attempt = 1u64;
  while !recorder.contains(probe_file) {
    assert!(
      Instant::now() < deadline,
      "timed out waiting for: OS watch readiness on {}",
      probe_file.display()
    );
    if attempt == 1 || attempt % 4 == 0 {
      write_with_mtime(
        probe_file,
        content,
        base_mtime + Duration::from_secs(attempt),
      );
    }
    attempt += 1;
    tokio::time::sleep(Duration::from_millis(15)).await;
  }

  write_with_mtime(probe_file, content, base_mtime);
  wait_until("probe file mtime restored", || {
    let (files, _) = watcher.collect_time_info_entries();
    matches!(
      find_entry(&files, probe_file),
      Some(TimeInfoEntry::Entry { timestamp, .. }) if *timestamp == base_mtime_ms
    )
  })
  .await;
  recorder.clear();
}

/// Regression test for #83: 32,768 missing paths in a single directory must
/// deduplicate in O(n) via per-dir `InternedPathMap` while preserving file/missing overlap.
#[tokio::test]
async fn large_single_dir_missing_targets_deduplicate_in_linear_time() {
  let old_mtime = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let new_mtime = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
  let new_mtime_ms = 1_700_000_000_000;

  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp.path().canonicalize().expect("canonicalize");
  let src = root.join("src");
  fs::create_dir_all(&src).expect("create src");

  let overlap = src.join("overlap.js");
  write_with_mtime(&overlap, "overlap", old_mtime);

  let mut missing = Vec::with_capacity(32_768);
  for i in 0..32_766 {
    missing.push(src.join(format!("miss_{i}.js")));
  }
  missing.push(overlap.clone());
  missing.push(src.join("miss_0.js"));

  let watcher = new_watcher(Default::default());
  let recorder = Recorder::default();

  tokio::time::timeout(
    Duration::from_secs(15),
    watch_update(
      &watcher,
      &recorder,
      (std::slice::from_ref(&overlap), &[]),
      (&[], &[]),
      (&missing, &[]),
    ),
  )
  .await
  .expect("32,768 missing paths watch must complete promptly");

  let (files, _) = watcher.collect_time_info_entries();
  assert_eq!(
    files
      .iter()
      .filter(|(p, _)| Path::new(p) == overlap)
      .count(),
    1,
    "overlap.js must appear once"
  );
  assert!(matches!(
    find_entry(&files, &overlap),
    Some(TimeInfoEntry::Entry {
      timestamp: 1_600_000_000_000,
      ..
    })
  ));
  assert_eq!(
    find_entry(&files, &src.join("miss_0.js")),
    Some(&TimeInfoEntry::Null)
  );

  let target_miss = src.join("miss_12345.js");
  write_with_mtime(&target_miss, "materialized", new_mtime);
  wait_until("materialized missing path", || {
    let (files_after, _) = watcher.collect_time_info_entries();
    recorder.contains(&target_miss)
      && matches!(
        find_entry(&files_after, &target_miss),
        Some(TimeInfoEntry::Entry { timestamp, .. }) if *timestamp == new_mtime_ms
      )
  })
  .await;

  watch_update(
    &watcher,
    &recorder,
    (&[], &[overlap]),
    (&[], &[]),
    (&[], &missing),
  )
  .await;
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
  watcher.close().await.expect("close watcher");
}

/// Regression test for multi-level initial context scan completing synchronously
/// before `watch().await` returns.
#[tokio::test]
async fn multi_level_initial_context_scan_records_all_descendants_before_watch_returns() {
  let old_mtime = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp.path().canonicalize().expect("canonicalize");
  let (a, b, c) = (root.join("a"), root.join("a/b"), root.join("a/b/c"));
  let leaf = c.join("leaf.js");
  fs::create_dir_all(&c).expect("create a/b/c");
  write_with_mtime(&leaf, "leaf", old_mtime);

  let watcher = new_watcher(Default::default());
  let recorder = Recorder::default();
  watch_update(
    &watcher,
    &recorder,
    (&[], &[]),
    (std::slice::from_ref(&root), &[]),
    (&[], &[]),
  )
  .await;

  let (files, dirs) = watcher.collect_time_info_entries();
  assert!(matches!(
    find_entry(&files, &leaf),
    Some(TimeInfoEntry::Entry {
      timestamp: 1_600_000_000_000,
      ..
    })
  ));
  for dir in [&root, &a, &b, &c] {
    assert!(matches!(
      find_entry(&dirs, dir),
      Some(TimeInfoEntry::OnlySafeTimeEntry { .. })
    ));
  }

  watcher.close().await.expect("close watcher");
}

/// Regression test: when `events.rs` is mid-scan on `pages`, `watch([], [root], [])`
/// waits for the in-flight scan and covers `pages`'s descendants before returning.
#[tokio::test]
async fn concurrent_root_watch_waits_for_inflight_subdir_scan_and_covers_descendants() {
  let old_mtime = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let tmp = tempfile::tempdir().expect("tempdir");
  let tmp_root = tmp.path().canonicalize().expect("canonicalize");
  let root = tmp_root.join("root");
  let pages = root.join("pages");
  let staging_pages = tmp_root.join("staging").join("pages");
  let staging_sub = staging_pages.join("sub");
  let bbb_gate = pages.join("bbb_gate");
  let route_js = pages.join("sub").join("route.js");

  fs::create_dir_all(&root).expect("create root");
  fs::create_dir_all(&staging_sub).expect("create staging/pages/sub");
  write_with_mtime(&staging_pages.join("bbb_gate"), "gate", old_mtime);
  write_with_mtime(&staging_sub.join("route.js"), "route", old_mtime);

  let (ignored, in_pages, gate_pages) = gate_ignored(&bbb_gate);
  let watcher = new_watcher(ignored);
  let recorder = Recorder::default();
  let release_guard = ReleaseOnDrop(Arc::clone(&gate_pages));

  watch_update(
    &watcher,
    &recorder,
    (&[], &[]),
    (std::slice::from_ref(&pages), &[]),
    (&[], &[]),
  )
  .await;

  fs::rename(&staging_pages, &pages).expect("materialize pages");
  tokio::time::timeout(Duration::from_secs(5), in_pages.notified())
    .await
    .expect("events.rs should enter scan_directory(pages) and hit bbb_gate");

  let mut watch_fut = Box::pin(watch_update(
    &watcher,
    &recorder,
    (&[], &[]),
    (std::slice::from_ref(&root), &[]),
    (&[], &[]),
  ));
  assert!(
    tokio::time::timeout(Duration::from_millis(50), &mut watch_fut)
      .await
      .is_err(),
    "watch([root]) must wait while dw(pages).scanning == true"
  );

  drop(release_guard);
  tokio::time::timeout(Duration::from_secs(5), watch_fut)
    .await
    .expect("watch([root]) should complete once dw(pages) finishes");

  let (files, dirs) = watcher.collect_time_info_entries();
  assert!(matches!(
    find_entry(&files, &route_js),
    Some(TimeInfoEntry::Entry {
      timestamp: 1_600_000_000_000,
      ..
    })
  ));
  assert!(matches!(
    find_entry(&dirs, &pages.join("sub")),
    Some(TimeInfoEntry::OnlySafeTimeEntry { .. })
  ));

  watcher.close().await.expect("close watcher");
}

/// Regression test: live files and subdirectories created while `scan_nested_directory`
/// is paused on `ignored` survive stale pruning, while a live create+delete stays absent.
#[tokio::test]
async fn mid_scan_live_created_file_and_subdir_survive_stale_pruning() {
  let old_mtime = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let new_mtime = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
  let old_mtime_ms = 1_600_000_000_000;
  let new_mtime_ms = 1_700_000_000_000;

  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp.path().canonicalize().expect("canonicalize");
  let pages = root.join("pages");
  let a_gate = pages.join("a_gate.js");
  let b_file = pages.join("b.js");

  fs::create_dir_all(&pages).expect("create pages");
  write_with_mtime(&a_gate, "gate", old_mtime);

  let (ignored, entered, gate) = gate_ignored(&a_gate);
  let watcher = new_watcher(ignored);
  let recorder = Recorder::default();

  ensure_os_watch_ready(&watcher, &recorder, &b_file, "b", old_mtime, old_mtime_ms).await;

  let release_guard = ReleaseOnDrop(Arc::clone(&gate));
  let mut watch_fut = Box::pin(watch_update(
    &watcher,
    &recorder,
    (&[], std::slice::from_ref(&b_file)),
    (std::slice::from_ref(&pages), &[]),
    (&[], &[]),
  ));

  tokio::select! {
    _ = &mut watch_fut => panic!("watch([pages]) finished before gate released"),
    _ = tokio::time::timeout(Duration::from_secs(5), entered.notified()) => {}
  }

  let staging_sub = root.join("staging").join("new_sub");
  let new_file = pages.join("new_file.js");
  let new_sub = pages.join("new_sub");
  let deep_file = new_sub.join("deep.js");
  let transient_file = pages.join("transient.js");
  fs::create_dir_all(&staging_sub).expect("create staging new_sub");
  write_with_mtime(&staging_sub.join("deep.js"), "deep-file", new_mtime);

  write_with_mtime(&new_file, "new-file", new_mtime);
  fs::rename(&staging_sub, &new_sub).expect("atomically materialize new_sub");
  write_with_mtime(&transient_file, "transient", new_mtime);

  wait_until(
    "events.rs records mid-scan creations before gate release",
    || {
      let (files, dirs) = watcher.collect_time_info_entries();
      matches!(find_entry(&files, &new_file), Some(TimeInfoEntry::Entry { timestamp, .. }) if *timestamp == new_mtime_ms)
        && matches!(
          find_entry(&dirs, &new_sub),
          Some(TimeInfoEntry::OnlySafeTimeEntry { .. })
        )
        && matches!(find_entry(&files, &deep_file), Some(TimeInfoEntry::Entry { timestamp, .. }) if *timestamp == new_mtime_ms)
        && matches!(find_entry(&files, &transient_file), Some(TimeInfoEntry::Entry { timestamp, .. }) if *timestamp == new_mtime_ms)
    },
  )
  .await;

  fs::remove_file(&transient_file).expect("remove transient file");
  wait_until("events.rs processes mid-scan removal of transient", || {
    let (files, _) = watcher.collect_time_info_entries();
    find_entry(&files, &transient_file).is_none()
  })
  .await;

  drop(release_guard);
  tokio::time::timeout(Duration::from_secs(5), watch_fut)
    .await
    .expect("watch([pages]) should finish after gate release");

  let (files, dirs) = watcher.collect_time_info_entries();
  assert!(
    matches!(find_entry(&files, &b_file), Some(TimeInfoEntry::Entry { timestamp, .. }) if *timestamp == old_mtime_ms)
  );
  assert!(
    matches!(find_entry(&files, &new_file), Some(TimeInfoEntry::Entry { timestamp, .. }) if *timestamp == new_mtime_ms)
  );
  assert!(matches!(
    find_entry(&dirs, &new_sub),
    Some(TimeInfoEntry::OnlySafeTimeEntry { .. })
  ));
  assert!(
    matches!(find_entry(&files, &deep_file), Some(TimeInfoEntry::Entry { timestamp, .. }) if *timestamp == new_mtime_ms)
  );
  assert_eq!(find_entry(&files, &transient_file), None);

  watch_update(&watcher, &recorder, (&[], &[]), (&[], &[pages]), (&[], &[])).await;
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
  watcher.close().await.expect("close watcher");
}

/// Regression test: concurrent multi-subdir recovery scan and `unwatch_directory`
/// must leave 0 orphan `DirectoryWatcher` instances.
#[tokio::test]
async fn concurrent_multi_subdir_scan_and_unwatch_leaves_zero_orphan_watchers() {
  let tmp = tempfile::tempdir().expect("tempdir gated");
  let root = tmp.path().canonicalize().expect("canonicalize");
  let ctx = root.join("ctx");
  let staging = root.join("staging");
  for i in 0..64 {
    fs::create_dir_all(staging.join(format!("sub_{i:03}"))).expect("create gated subdir");
  }
  let gate_target = ctx.join("sub_032");
  let (ignored, entered, gate) = gate_ignored(&gate_target);
  let watcher = new_watcher(ignored);
  let recorder = Recorder::default();
  let release_guard = ReleaseOnDrop(Arc::clone(&gate));

  watch_update(
    &watcher,
    &recorder,
    (&[], &[]),
    (std::slice::from_ref(&ctx), &[]),
    (&[], &[]),
  )
  .await;

  fs::rename(&staging, &ctx).expect("materialize gated ctx");
  tokio::time::timeout(Duration::from_secs(5), entered.notified())
    .await
    .expect("events.rs should hit gate during absent_dws recovery scan");

  watch_update(
    &watcher,
    &recorder,
    (&[], &[]),
    (&[], std::slice::from_ref(&ctx)),
    (&[], &[]),
  )
  .await;

  let sub_0 = ctx.join("sub_000");
  if sub_0.exists() {
    fs::remove_dir_all(&sub_0).expect("remove sub_000");
  }
  watch_update(
    &watcher,
    &recorder,
    (&[], &[]),
    (std::slice::from_ref(&ctx), &[]),
    (&[], &[]),
  )
  .await;
  watch_update(
    &watcher,
    &recorder,
    (&[], &[]),
    (&[], std::slice::from_ref(&ctx)),
    (&[], &[]),
  )
  .await;

  drop(release_guard);
  wait_until("gated post-unwatch has 0 orphan watchers", || {
    watcher_counts(&watcher) == (0, (0, 0))
  })
  .await;
  watcher.close().await.expect("close gated watcher");
}
