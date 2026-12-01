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
use rspack_util::{fx_hash::FxHashSet, time::current_time};
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
  TimeInfoEntries, TimeInfoEntry,
  testing::{TargetScanGate, arm_target_scan_gate, disk_watch_metrics, watcher_counts},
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

struct ReleaseTargetGateOnDrop(Arc<TargetScanGate>);

impl Drop for ReleaseTargetGateOnDrop {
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
  let deadline = Instant::now() + Duration::from_secs(5);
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

  let deadline = Instant::now() + Duration::from_secs(5);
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

/// Regression test for mid-scan `stale_files` / `stale_dirs` erasure:
/// live files and subdirectories created and recorded by `events.rs` while
/// `scan_nested_directory` is paused on `ignored` must NOT be wiped when the
/// scan resumes, while a live create+delete must remain absent.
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

  // Warm up the OS watch on `(pages, NonRecursive)` using `b_file` so the
  // subsequent context watch reuses the live stream without restarting it.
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
    matches!(find_entry(&files, &b_file), Some(TimeInfoEntry::Entry { timestamp, .. }) if *timestamp == old_mtime_ms),
    "b.js should remain recorded: {files:?}"
  );
  assert!(
    matches!(find_entry(&files, &new_file), Some(TimeInfoEntry::Entry { timestamp, .. }) if *timestamp == new_mtime_ms),
    "live new_file.js must survive stale_files pruning: {files:?}"
  );
  assert!(
    matches!(
      find_entry(&dirs, &new_sub),
      Some(TimeInfoEntry::OnlySafeTimeEntry { .. })
    ),
    "live new_sub must survive stale_dirs pruning: {dirs:?}"
  );
  assert!(
    matches!(find_entry(&files, &deep_file), Some(TimeInfoEntry::Entry { timestamp, .. }) if *timestamp == new_mtime_ms),
    "live new_sub/deep.js must survive stale_dirs pruning: {files:?}"
  );
  assert_eq!(
    find_entry(&files, &transient_file),
    None,
    "genuinely removed transient file must stay absent"
  );

  watch_update(&watcher, &recorder, (&[], &[]), (&[], &[pages]), (&[], &[])).await;
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
  watcher.close().await.expect("close watcher");
}

/// Regression test for TOCTOU orphan `DirectoryWatcher` leak:
/// concurrent `events.rs` multi-subdir scanning and `unwatch_directory` must
/// leave 0 orphan `DirectoryWatcher` instances (`watcher_counts == (0, (0, 0))`).
#[tokio::test]
async fn concurrent_multi_subdir_scan_and_unwatch_leaves_zero_orphan_watchers() {
  for iter in 0..10u64 {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("canonicalize");
    let ctx = root.join("ctx");
    let staging = root.join("staging");
    for i in 0..64 {
      let sub = staging.join(format!("sub_{i:03}"));
      fs::create_dir_all(&sub).expect("create staging subdir");
      fs::write(sub.join("index.js"), "export default 1;").expect("write index.js");
    }

    let watcher = new_watcher(Default::default());
    let recorder = Recorder::default();

    // Watch absent `ctx` so `events.rs` runs `scan_directory_tree` on materialization.
    watch_update(
      &watcher,
      &recorder,
      (&[], &[]),
      (std::slice::from_ref(&ctx), &[]),
      (&[], &[]),
    )
    .await;

    fs::rename(&staging, &ctx).expect("materialize ctx with 64 subdirs");
    if iter % 3 != 0 {
      tokio::time::sleep(Duration::from_millis(iter % 5)).await;
    }

    watch_update(
      &watcher,
      &recorder,
      (&[], &[]),
      (&[], std::slice::from_ref(&ctx)),
      (&[], &[]),
    )
    .await;

    // Drain any in-flight `events.rs` scan task before asserting zero orphans.
    wait_until("drain in-flight unwatch cleanup", || {
      watcher_counts(&watcher) == (0, (0, 0))
    })
    .await;
    watcher.close().await.expect("close watcher");
  }

  // Deterministic gated variant: pause `events.rs` in `ignored` during `absent_dws`
  // scan, unwatch `ctx`, then resume `events.rs` so `new_child_dirs` loop runs
  // strictly after `unwatch_directory_inner(ctx)`.
  let tmp = tempfile::tempdir().expect("tempdir gated");
  let root = tmp.path().canonicalize().expect("canonicalize");
  let ctx = root.join("ctx");
  let staging = root.join("staging");
  for i in 0..64 {
    let sub = staging.join(format!("sub_{i:03}"));
    fs::create_dir_all(&sub).expect("create gated subdir");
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

  // Exercise unwatch + remove subdir + immediate re-watch before releasing gate.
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

/// Regression test for `DiskWatcher::watch` stale `WatchPattern` mode leak:
/// `NonRecursive -> Recursive -> NonRecursive` transitions must unwatch the
/// previous mode and maintain `active_patterns == 1`, while unchanged updates
/// do 0 watch/unwatch calls.
#[tokio::test]
async fn disk_watcher_mode_transitions_unwatch_stale_patterns_without_leaks() {
  let old_mtime = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let new_mtime = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
  let new_mtime_ms = 1_700_000_000_000;

  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp.path().canonicalize().expect("canonicalize");
  let ctx = root.join("ctx");
  let existing = ctx.join("existing.js");
  let deep_missing = ctx.join("a").join("b").join("missing.js");
  fs::create_dir_all(&ctx).expect("create ctx");
  write_with_mtime(&existing, "v1", old_mtime);

  let watcher = new_watcher(Default::default());
  let recorder = Recorder::default();

  // Step 1: watch `ctx` (NonRecursive).
  watch_update(
    &watcher,
    &recorder,
    (&[], &[]),
    (std::slice::from_ref(&ctx), &[]),
    (&[], &[]),
  )
  .await;
  let m1 = disk_watch_metrics(&watcher);
  assert_eq!(m1.active_patterns, 1, "step 1 active_patterns: {m1:?}");
  assert_eq!(m1.watch_calls, 1);
  assert_eq!(m1.unwatch_calls, 0);

  // Step 2: add deep missing path (depth >= 2) -> upgrades `ctx` to Recursive.
  watch_update(
    &watcher,
    &recorder,
    (&[], &[]),
    (&[], &[]),
    (std::slice::from_ref(&deep_missing), &[]),
  )
  .await;
  let m2 = disk_watch_metrics(&watcher);
  assert_eq!(
    m2.active_patterns, 1,
    "upgrading NonRecursive -> Recursive must not leak old pattern: {m2:?}"
  );
  assert_eq!(m2.watch_calls, 2);
  assert_eq!(m2.unwatch_calls, 1);

  // Step 3: unwatch deep missing path -> downgrades `ctx` back to NonRecursive.
  watch_update(
    &watcher,
    &recorder,
    (&[], &[]),
    (&[], &[]),
    (&[], std::slice::from_ref(&deep_missing)),
  )
  .await;
  let m3 = disk_watch_metrics(&watcher);
  assert_eq!(
    m3.active_patterns, 1,
    "downgrading Recursive -> NonRecursive must not leak Recursive pattern: {m3:?}"
  );
  assert_eq!(m3.watch_calls, 3);
  assert_eq!(m3.unwatch_calls, 2);

  // Step 4: unchanged pattern with additional file subscription must do 0 watch/unwatch calls (#82).
  watch_update(
    &watcher,
    &recorder,
    (std::slice::from_ref(&existing), &[]),
    (&[], &[]),
    (&[], &[]),
  )
  .await;
  let m4 = disk_watch_metrics(&watcher);
  assert_eq!(
    m4, m3,
    "unchanged pattern must trigger 0 watch/unwatch calls"
  );

  // Verify OS watch remains functional after downgrade.
  recorder.clear();
  write_with_mtime(&existing, "v2", new_mtime);
  wait_until("existing.js edit delivered after mode downgrade", || {
    let (files, _) = watcher.collect_time_info_entries();
    recorder.contains(&existing)
      && matches!(find_entry(&files, &existing), Some(TimeInfoEntry::Entry { timestamp, .. }) if *timestamp == new_mtime_ms)
  })
  .await;

  watch_update(
    &watcher,
    &recorder,
    (&[], &[existing]),
    (&[], &[ctx]),
    (&[], &[]),
  )
  .await;
  assert_eq!(disk_watch_metrics(&watcher).active_patterns, 0);
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
  watcher.close().await.expect("close watcher");
}

/// Regression test for Probe 4D (`scan_target_list` / `scan_added_targets`):
/// live creations and deletions recorded by `events.rs` between
/// `stat_watched_target` and commit must survive `scan_target_list` commit
/// (preserving `FileTime::observed` with `accuracy == 0`, keeping `Null` on
/// live create+delete, and never resurrecting a live-deleted file).
#[tokio::test]
async fn mid_target_scan_live_creations_and_deletes_preserve_observed_state() {
  let old_mtime = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let old_mtime_ms = 1_600_000_000_000;

  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp.path().canonicalize().expect("canonicalize");
  let non_ctx = root.join("non_ctx");
  let ready_file = non_ctx.join("ready.js");
  let live_file = non_ctx.join("live.js");
  let transient_file = non_ctx.join("transient.js");
  let stale_deleted_file = non_ctx.join("stale_deleted.js");
  let missing_live_file = non_ctx.join("missing_live.js");

  fs::create_dir_all(&non_ctx).expect("create non_ctx");
  let watcher = new_watcher(Default::default());
  let recorder = Recorder::default();

  // Confirm the `(non_ctx, NonRecursive)` OS watch is live before gating.
  ensure_os_watch_ready(
    &watcher,
    &recorder,
    &ready_file,
    "ready",
    old_mtime,
    old_mtime_ms,
  )
  .await;

  write_with_mtime(&stale_deleted_file, "stale", old_mtime);
  let gate = arm_target_scan_gate(&watcher, &non_ctx);
  let release_guard = ReleaseTargetGateOnDrop(Arc::clone(&gate));

  watch_update(
    &watcher,
    &recorder,
    (
      &[
        live_file.clone(),
        transient_file.clone(),
        stale_deleted_file.clone(),
      ],
      &[],
    ),
    (&[], &[]),
    (std::slice::from_ref(&missing_live_file), &[]),
  )
  .await;

  tokio::time::timeout(Duration::from_secs(5), gate.wait_entered())
    .await
    .expect("scan_added_targets should pause at TargetScanGate before commit");

  let before_create_ms = current_time();
  write_with_mtime(&live_file, "live", old_mtime);
  write_with_mtime(&transient_file, "transient", old_mtime);
  write_with_mtime(&missing_live_file, "missing-live", old_mtime);
  fs::remove_file(&stale_deleted_file).expect("remove stale_deleted.js");

  wait_until(
    "events.rs records live creations and stale deletion while scan_target_list is gated",
    || {
      let (files, _) = watcher.collect_time_info_entries();
      matches!(
        find_entry(&files, &live_file),
        Some(TimeInfoEntry::Entry { safe_time, timestamp, accuracy })
          if *timestamp == old_mtime_ms && *accuracy == 0 && *safe_time >= before_create_ms
      ) && matches!(
        find_entry(&files, &transient_file),
        Some(TimeInfoEntry::Entry { safe_time, timestamp, accuracy })
          if *timestamp == old_mtime_ms && *accuracy == 0 && *safe_time >= before_create_ms
      ) && matches!(
        find_entry(&files, &missing_live_file),
        Some(TimeInfoEntry::Entry { safe_time, timestamp, accuracy })
          if *timestamp == old_mtime_ms && *accuracy == 0 && *safe_time >= before_create_ms
      ) && find_entry(&files, &stale_deleted_file) == Some(&TimeInfoEntry::Null)
    },
  )
  .await;

  fs::remove_file(&transient_file).expect("remove transient.js");
  wait_until("events.rs processes live deletion of transient.js", || {
    let (files, _) = watcher.collect_time_info_entries();
    find_entry(&files, &transient_file) == Some(&TimeInfoEntry::Null)
  })
  .await;

  drop(release_guard);
  tokio::time::timeout(Duration::from_secs(5), gate.wait_finished())
    .await
    .expect("scan_target_list should finish after gate release");

  let (files, _) = watcher.collect_time_info_entries();
  assert!(
    matches!(
      find_entry(&files, &live_file),
      Some(TimeInfoEntry::Entry { safe_time, timestamp, accuracy })
        if *timestamp == old_mtime_ms && *accuracy == 0 && *safe_time >= before_create_ms
    ),
    "live.js must keep observed FileTime after scan_target_list commit: {files:?}"
  );
  assert!(
    matches!(
      find_entry(&files, &missing_live_file),
      Some(TimeInfoEntry::Entry { safe_time, timestamp, accuracy })
        if *timestamp == old_mtime_ms && *accuracy == 0 && *safe_time >= before_create_ms
    ),
    "missing_live.js must keep observed FileTime after scan_target_list commit: {files:?}"
  );
  assert_eq!(
    find_entry(&files, &transient_file),
    Some(&TimeInfoEntry::Null),
    "live create+delete transient.js must remain Null: {files:?}"
  );
  assert_eq!(
    find_entry(&files, &stale_deleted_file),
    Some(&TimeInfoEntry::Null),
    "live-deleted stale_deleted.js must not be resurrected by stale File stat: {files:?}"
  );

  watch_update(
    &watcher,
    &recorder,
    (
      &[],
      &[ready_file, live_file, transient_file, stale_deleted_file],
    ),
    (&[], &[]),
    (&[], &[missing_live_file]),
  )
  .await;
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
  watcher.close().await.expect("close watcher");
}
