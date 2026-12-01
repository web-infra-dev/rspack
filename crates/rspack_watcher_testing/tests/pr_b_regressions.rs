#[cfg(unix)]
use std::os::unix::fs::symlink as symlink_dir;
#[cfg(windows)]
use std::os::windows::fs::symlink_dir;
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
  TimeInfoEntries, TimeInfoEntry,
  testing::{disk_watch_metrics, watcher_counts},
};
use tokio::sync::Notify;

#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<String>>>);

impl Recorder {
  #[cfg_attr(any(target_os = "macos", target_os = "windows"), allow(dead_code))]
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

fn gate_ignored(
  gate_target: &Path,
  ignored_target: Option<&Path>,
) -> (
  FsWatcherIgnored,
  Arc<Notify>,
  Arc<ExplicitGate>,
  Arc<AtomicBool>,
) {
  let gate_str = gate_target.to_string_lossy().into_owned();
  let ignore_str = ignored_target.map(|p| p.to_string_lossy().into_owned());
  let entered = Arc::new(Notify::new());
  let gate = ExplicitGate::new();
  let fired = Arc::new(AtomicBool::new(false));
  let checked_ignored = Arc::new(AtomicBool::new(false));

  let entered_cb = Arc::clone(&entered);
  let gate_cb = Arc::clone(&gate);
  let checked_cb = Arc::clone(&checked_ignored);
  let ignored = FsWatcherIgnored::Function(Arc::new(move |path: String| {
    let entered = Arc::clone(&entered_cb);
    let gate = Arc::clone(&gate_cb);
    let fired = Arc::clone(&fired);
    let checked_ignored = Arc::clone(&checked_cb);
    let gate_str = gate_str.clone();
    let ignore_str = ignore_str.clone();
    Box::pin(async move {
      if path == gate_str && !fired.swap(true, Ordering::SeqCst) {
        entered.notify_one();
        gate.wait().await;
      }
      if ignore_str.as_ref().is_some_and(|p| p == &path) {
        checked_ignored.store(true, Ordering::SeqCst);
        return true;
      }
      false
    })
  }));
  (ignored, entered, gate, checked_ignored)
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

/// Regression test for #82: updating unrelated file subscriptions must keep all
/// existing 1,024 context subdirectories watched with 0 OS watch teardowns or setups.
#[tokio::test]
async fn unrelated_file_subscription_update_causes_zero_os_watch_teardown_across_1024_subdirs() {
  let old_mtime = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let new_mtime = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp.path().canonicalize().expect("canonicalize");
  let (ctx, src) = (root.join("ctx"), root.join("src"));
  let (file_a, file_b) = (src.join("a.js"), src.join("b.js"));

  fs::create_dir_all(&ctx).expect("create ctx");
  fs::create_dir_all(&src).expect("create src");
  write_with_mtime(&file_a, "export const a = 1;", old_mtime);
  write_with_mtime(&file_b, "export const b = 2;", old_mtime);

  let mut sub_512_item = PathBuf::new();
  for i in 0..1024 {
    let sub = ctx.join(format!("sub_{i}"));
    fs::create_dir(&sub).expect("create subdir");
    let item = sub.join("item.js");
    write_with_mtime(&item, "export default 0;", old_mtime);
    if i == 512 {
      sub_512_item = item;
    }
  }
  let _ = (&sub_512_item, new_mtime);
  let deep_missing = ctx
    .join("sub_0")
    .join("absent_a")
    .join("absent_b")
    .join("m.js");

  let watcher = new_watcher(Default::default());
  let recorder = Recorder::default();
  watch_update(
    &watcher,
    &recorder,
    (std::slice::from_ref(&file_a), &[]),
    (std::slice::from_ref(&ctx), &[]),
    (std::slice::from_ref(&deep_missing), &[]),
  )
  .await;

  let before = disk_watch_metrics(&watcher);
  #[cfg(not(any(target_os = "macos", target_os = "windows")))]
  assert!(
    before.active_patterns >= 1025,
    "expected >= 1025 active OS watch patterns on Linux, got {}",
    before.active_patterns
  );

  watch_update(
    &watcher,
    &recorder,
    (std::slice::from_ref(&file_b), std::slice::from_ref(&file_a)),
    (&[], &[]),
    (&[], &[]),
  )
  .await;

  let after = disk_watch_metrics(&watcher);
  assert_eq!(after.watch_calls, before.watch_calls, "0 OS watch setups");
  assert_eq!(
    after.unwatch_calls, before.unwatch_calls,
    "0 OS watch teardowns"
  );
  assert_eq!(after.active_patterns, before.active_patterns);

  #[cfg(not(any(target_os = "macos", target_os = "windows")))]
  {
    recorder.clear();
    write_with_mtime(&sub_512_item, "export default 1;", new_mtime);
    wait_until("sub_512/item.js change", || {
      recorder.contains(&sub_512_item)
    })
    .await;
  }

  watch_update(
    &watcher,
    &recorder,
    (&[], &[file_b]),
    (&[], &[ctx]),
    (&[], &[deep_missing]),
  )
  .await;
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
  watcher.close().await.expect("close watcher");
}

/// Regression test for #80:
/// 1) Scan filters entries via `ignored` BEFORE reading/checking per-entry `mtime`.
/// 2) On Linux, newly discovered BFS subdirectories get their NonRecursive OS watch
///    before scanning their descendants.
#[tokio::test]
async fn bfs_watch_before_scan_and_filter_before_stat() {
  let old_mtime = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let new_mtime = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
  let new_mtime_ms = 1_700_000_000_000;

  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp.path().canonicalize().expect("canonicalize");
  let templates = root.join("templates");
  let pages = templates.join("pages");
  let a_gate = pages.join("a_gate.js");
  let b_kept = pages.join("b_kept.js");
  let c_ignored = pages.join("c_ignored.js");
  let sub = pages.join("sub");
  let deep = sub.join("deep.js");

  fs::create_dir_all(&sub).expect("create sub");
  write_with_mtime(&a_gate, "gate", old_mtime);
  write_with_mtime(&b_kept, "kept-v1", old_mtime);
  write_with_mtime(&c_ignored, "ignored", old_mtime);
  write_with_mtime(&deep, "deep", old_mtime);

  let (ignored, entered_a, gate_a, checked_ignored) = gate_ignored(&a_gate, Some(&c_ignored));
  let watcher = new_watcher(ignored);
  let recorder = Recorder::default();
  let release_a = ReleaseOnDrop(Arc::clone(&gate_a));

  let watch_fut = watch_update(
    &watcher,
    &recorder,
    (&[], &[]),
    (std::slice::from_ref(&templates), &[]),
    (&[], &[]),
  );
  let edit_during_a = async {
    tokio::time::timeout(Duration::from_secs(5), entered_a.notified())
      .await
      .expect("should enter ignored for a_gate.js");
    write_with_mtime(&b_kept, "kept-v2", new_mtime);
    drop(release_a);
  };
  tokio::join!(watch_fut, edit_during_a);

  assert!(checked_ignored.load(Ordering::SeqCst));
  let (files, _) = watcher.collect_time_info_entries();
  assert!(
    matches!(
      find_entry(&files, &b_kept),
      Some(TimeInfoEntry::Entry { timestamp, .. }) if *timestamp == new_mtime_ms
    ),
    "b_kept.js must be statted after ignored filtering: {files:?}"
  );
  assert_eq!(find_entry(&files, &c_ignored), None);
  watch_update(
    &watcher,
    &recorder,
    (&[], &[]),
    (&[], &[templates]),
    (&[], &[]),
  )
  .await;
  watcher.close().await.expect("close watcher");

  #[cfg(not(any(target_os = "macos", target_os = "windows")))]
  {
    let newer_mtime = UNIX_EPOCH + Duration::from_secs(1_750_000_000);
    let newer_mtime_ms = 1_750_000_000_000;
    let tmp2 = tempfile::tempdir().expect("tempdir2");
    let root2 = tmp2.path().canonicalize().expect("canonicalize2");
    let templates2 = root2.join("templates");
    let pages2 = templates2.join("pages");
    let b_kept2 = pages2.join("b_kept.js");
    let sub2 = pages2.join("sub");
    let deep2 = sub2.join("deep.js");
    fs::create_dir_all(&sub2).expect("create sub2");
    write_with_mtime(&b_kept2, "kept-v1", old_mtime);
    write_with_mtime(&deep2, "deep", old_mtime);

    let (ignored2, entered_deep, gate_deep, _) = gate_ignored(&deep2, None);
    let watcher2 = new_watcher(ignored2);
    let recorder2 = Recorder::default();
    let release_deep = ReleaseOnDrop(Arc::clone(&gate_deep));
    let watch_fut2 = watch_update(
      &watcher2,
      &recorder2,
      (&[], &[]),
      (std::slice::from_ref(&templates2), &[]),
      (&[], &[]),
    );
    let edit_during_deep = async {
      tokio::time::timeout(Duration::from_secs(5), entered_deep.notified())
        .await
        .expect("should enter ignored for sub/deep.js");
      write_with_mtime(&b_kept2, "kept-v3", newer_mtime);
      drop(release_deep);
    };
    tokio::join!(watch_fut2, edit_during_deep);

    wait_until("pages2 OS watch captures b_kept2 edit", || {
      let (files2, _) = watcher2.collect_time_info_entries();
      matches!(
        find_entry(&files2, &b_kept2),
        Some(TimeInfoEntry::Entry { timestamp, .. }) if *timestamp == newer_mtime_ms
      )
    })
    .await;
    watcher2.close().await.expect("close watcher2");
  }
}

/// Regression test for #81: missing nested explicit context appearing as a directory
/// symlink under `follow_symlinks: false` recovers, records nested entries, notifies,
/// keeps delivering subsequent edits on Linux, and cleans up parent tracking on unwatch.
#[cfg(any(unix, windows))]
#[tokio::test]
async fn absent_nested_explicit_context_symlink_recovers_and_keeps_notifying() {
  let old_mtime = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp.path().canonicalize().expect("canonicalize");
  let sub = root.join("sub");
  let templates = sub.join("templates");
  let workspace = root.join("workspace");
  let physical_page = workspace.join("page.txt");
  let physical_nested_page = workspace.join("nested").join("deep.txt");
  let logical_page = templates.join("page.txt");
  let logical_nested_page = templates.join("nested").join("deep.txt");

  fs::create_dir_all(&sub).expect("create sub");
  fs::create_dir_all(workspace.join("nested")).expect("create workspace nested");
  write_with_mtime(&physical_page, "page-1", old_mtime);
  write_with_mtime(&physical_nested_page, "deep-1", old_mtime);

  let watcher = new_watcher(Default::default());
  let recorder = Recorder::default();
  watch_update(
    &watcher,
    &recorder,
    (&[], &[]),
    (std::slice::from_ref(&templates), &[]),
    (&[], &[]),
  )
  .await;

  let (_, dirs_initial) = watcher.collect_time_info_entries();
  assert_eq!(
    find_entry(&dirs_initial, &templates),
    Some(&TimeInfoEntry::Null)
  );

  symlink_dir(&workspace, &templates).expect("create templates symlink");

  wait_until("nested symlinked context recovery", || {
    let (files, dirs) = watcher.collect_time_info_entries();
    matches!(
      find_entry(&dirs, &templates),
      Some(TimeInfoEntry::OnlySafeTimeEntry { .. })
    ) && matches!(
      find_entry(&files, &logical_page),
      Some(TimeInfoEntry::Entry {
        timestamp: 1_600_000_000_000,
        ..
      })
    ) && matches!(
      find_entry(&files, &logical_nested_page),
      Some(TimeInfoEntry::Entry {
        timestamp: 1_600_000_000_000,
        ..
      })
    ) && recorder.contains(&templates)
  })
  .await;

  #[cfg(not(any(target_os = "macos", target_os = "windows")))]
  {
    let new_mtime = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let new_mtime_ms = 1_700_000_000_000;
    let newer_mtime = UNIX_EPOCH + Duration::from_secs(1_750_000_000);
    let newer_mtime_ms = 1_750_000_000_000;

    recorder.clear();
    write_with_mtime(&physical_page, "page-2", new_mtime);
    wait_until("post-recovery page edit on Linux", || {
      let (files, _) = watcher.collect_time_info_entries();
      recorder.contains(&templates)
        && matches!(
          find_entry(&files, &logical_page),
          Some(TimeInfoEntry::Entry { timestamp, .. }) if *timestamp == new_mtime_ms
        )
    })
    .await;

    recorder.clear();
    write_with_mtime(&physical_nested_page, "deep-2", newer_mtime);
    wait_until("post-recovery nested edit on Linux", || {
      let (files, _) = watcher.collect_time_info_entries();
      recorder.contains(&templates)
        && matches!(
          find_entry(&files, &logical_nested_page),
          Some(TimeInfoEntry::Entry { timestamp, .. }) if *timestamp == newer_mtime_ms
        )
    })
    .await;
  }

  watch_update(
    &watcher,
    &recorder,
    (&[], &[]),
    (&[], &[templates]),
    (&[], &[]),
  )
  .await;
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
  watcher.close().await.expect("close watcher");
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
  assert_eq!(missing.len(), 32_768);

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
  let overlap_count = files
    .iter()
    .filter(|(p, _)| Path::new(p) == overlap)
    .count();
  assert_eq!(overlap_count, 1, "overlap.js must appear once");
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

/// Regression test for #77 & R1: unsubscribing files/missing/directories invokes
/// `ignored` 0 times, and non-context directories never enumerate sibling files.
#[tokio::test]
async fn unsubscribe_paths_and_non_context_siblings_invoke_ignored_zero_times() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp.path().canonicalize().expect("canonicalize");
  let (src, ctx) = (root.join("src"), root.join("ctx"));
  let (target, sibling) = (src.join("target.js"), src.join("unrelated-sibling.js"));
  let (inside, miss_a, miss_b) = (
    ctx.join("inside.js"),
    src.join("miss_a.js"),
    src.join("miss_b.js"),
  );

  fs::create_dir_all(&src).expect("create src");
  fs::create_dir_all(&ctx).expect("create ctx");
  fs::write(&target, "target").expect("write target");
  fs::write(&sibling, "sibling").expect("write sibling");
  fs::write(&inside, "inside").expect("write inside");

  let visited = Arc::new(Mutex::new(Vec::<String>::new()));
  let visited_cb = Arc::clone(&visited);
  let ignored = FsWatcherIgnored::Function(Arc::new(move |path: String| {
    let visited = Arc::clone(&visited_cb);
    Box::pin(async move {
      visited.lock().expect("lock visited").push(path);
      false
    })
  }));

  let watcher = new_watcher(ignored);
  let recorder = Recorder::default();

  watch_update(
    &watcher,
    &recorder,
    (std::slice::from_ref(&target), &[]),
    (std::slice::from_ref(&ctx), &[]),
    (&[miss_a.clone(), miss_b.clone()], &[]),
  )
  .await;

  {
    let seen = std::mem::take(&mut *visited.lock().expect("lock visited"));
    let sibling_str = sibling.to_string_lossy();
    assert!(
      !seen.iter().any(|p| p == sibling_str.as_ref()),
      "non-context directory must not call read_dir/ignored on unrelated sibling: {seen:?}"
    );
  }

  watch_update(
    &watcher,
    &recorder,
    (&[], &[target]),
    (&[], &[ctx]),
    (&[], &[miss_a, miss_b]),
  )
  .await;

  let unwatch_visited = std::mem::take(&mut *visited.lock().expect("lock visited"));
  assert!(
    unwatch_visited.is_empty(),
    "unsubscribing files/directories/missing must invoke ignored 0 times: {unwatch_visited:?}"
  );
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
  assert!(
    matches!(
      find_entry(&files, &leaf),
      Some(TimeInfoEntry::Entry {
        timestamp: 1_600_000_000_000,
        ..
      })
    ),
    "multi-level leaf must be recorded before watch() resolves: {files:?}"
  );
  for dir in [&root, &a, &b, &c] {
    assert!(
      matches!(
        find_entry(&dirs, dir),
        Some(TimeInfoEntry::OnlySafeTimeEntry { .. })
      ),
      "directory {} must be present before watch() resolves",
      dir.display()
    );
  }

  watcher.close().await.expect("close watcher");
}

/// Regression test for Windows CI job 141973813907 race:
/// When `events.rs` is mid-scan on `pages` (`dw(pages).scanning == true`),
/// `watch([], [root], [])` must wait for the in-flight scan and scan `pages`'s
/// descendants before returning, so `collect_time_info_entries()` has `route.js`.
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

  let (ignored, in_pages, gate_pages, _) = gate_ignored(&bbb_gate, None);
  let watcher = new_watcher(ignored);
  let recorder = Recorder::default();
  let release_guard = ReleaseOnDrop(Arc::clone(&gate_pages));

  // Step 1: subscribe to absent `pages` so `owner_loop` stays idle afterwards.
  watch_update(
    &watcher,
    &recorder,
    (&[], &[]),
    (std::slice::from_ref(&pages), &[]),
    (&[], &[]),
  )
  .await;

  // Step 2: atomically materialize `pages/{bbb_gate, sub/route.js}`; `events.rs`
  // recovers `pages` and blocks on `gate_pages` with `dw(pages).scanning == true`.
  fs::rename(&staging_pages, &pages).expect("materialize pages");
  tokio::time::timeout(Duration::from_secs(5), in_pages.notified())
    .await
    .expect("events.rs should enter scan_directory(pages) and hit bbb_gate");

  // Step 3: `watch([], [root], [])` must wait for `dw(pages)` rather than breaking early.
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

  // Step 4: release `gate_pages`; `watch([root])` must finish with `sub/route.js` recorded.
  drop(release_guard);
  tokio::time::timeout(Duration::from_secs(5), watch_fut)
    .await
    .expect("watch([root]) should complete once dw(pages) finishes");

  let (files, dirs) = watcher.collect_time_info_entries();
  assert!(
    matches!(
      find_entry(&files, &route_js),
      Some(TimeInfoEntry::Entry {
        timestamp: 1_600_000_000_000,
        ..
      })
    ),
    "pages/sub/route.js must be recorded immediately when watch([root]) resolves: {files:?}"
  );
  assert!(
    matches!(
      find_entry(&dirs, &pages.join("sub")),
      Some(TimeInfoEntry::OnlySafeTimeEntry { .. })
    ),
    "pages/sub must be recorded immediately when watch([root]) resolves: {dirs:?}"
  );

  watcher.close().await.expect("close watcher");
}
