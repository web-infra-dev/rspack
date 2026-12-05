use std::{
  fs,
  path::Path,
  sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
  },
  time::{Duration, SystemTime},
};

use rspack_paths::InternedPath;
use rspack_watcher::{
  FsEventKind, FsWatcherIgnored, TimeInfoEntries, TimeInfoEntry,
  testing::{ScanHarness, WatchOrderRecorder},
};
use tokio::sync::Notify;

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
  if let Some(parent) = path.parent() {
    fs::create_dir_all(parent).expect("create parent dir");
  }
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

#[tokio::test]
async fn basic_scan_for_non_recursive_context() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp.path().to_path_buf();
  let aged = SystemTime::now() - Duration::from_secs(3600);
  let now = SystemTime::now();

  let watched = root.join("watched.js");
  let changed = root.join("changed.js");
  let appeared = root.join("appeared.js");
  let absent = root.join("absent.js");
  let sibling = root.join("sibling.js");
  let sub = root.join("sub");
  let inner = sub.join("inner.js");

  write_with_mtime(&watched, "watched", aged);
  write_with_mtime(&changed, "changed", now);
  write_with_mtime(&appeared, "appeared", now);
  write_with_mtime(&sibling, "sibling", aged);
  write_with_mtime(&inner, "inner", aged);

  let start_time = now - Duration::from_secs(5);

  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let delta = harness
    .update(
      (vec![intern(&watched), intern(&changed)], vec![]),
      (vec![], vec![]),
      (vec![intern(&absent), intern(&appeared)], vec![]),
      start_time,
    )
    .await
    .expect("register targets");

  assert_eq!(delta.added_files.len(), 2);
  assert_eq!(delta.added_missing.len(), 2);
  assert_eq!(delta.dirs_to_scan, vec![intern(&root)]);

  let root_p = intern(&root);
  let sub_p = intern(&sub);
  assert!(
    !harness
      .directory_state(&root_p)
      .expect("root dw exists")
      .nested_watching,
    "file/missing subscriptions must keep nested_watching = false"
  );

  let (events, child_dirs) = harness.scan_directory(&root_p, true).await;

  assert!(
    child_dirs.is_empty(),
    "non-nested scan must not recurse into subdirectories: {child_dirs:?}"
  );
  assert!(
    harness.directory_state(&sub_p).is_none(),
    "sub directory watcher must not be created"
  );

  assert!(events.contains(&(intern(&changed), FsEventKind::Change)));
  assert!(events.contains(&(intern(&appeared), FsEventKind::Change)));
  assert!(!events.iter().any(|(path, _)| {
    matches!(
      path,
      p if p == &intern(&watched) || p == &intern(&absent) || p == &intern(&sibling) || p == &intern(&inner)
    )
  }));

  let (files, dirs) = harness.collect_time_info_entries();
  assert!(matches!(
    find_entry(&files, &watched),
    Some(TimeInfoEntry::Entry { .. })
  ));
  assert!(matches!(
    find_entry(&files, &changed),
    Some(TimeInfoEntry::Entry { .. })
  ));
  assert!(matches!(
    find_entry(&files, &appeared),
    Some(TimeInfoEntry::Entry { .. })
  ));
  assert!(matches!(
    find_entry(&files, &sibling),
    Some(TimeInfoEntry::Entry { .. })
  ));
  assert!(matches!(
    find_entry(&files, &sub),
    Some(TimeInfoEntry::ExistenceOnlyTimeEntry)
  ));
  assert!(matches!(
    find_entry(&files, &absent),
    Some(TimeInfoEntry::Null)
  ));
  assert!(find_entry(&files, &inner).is_none());
  assert!(dirs.is_empty());
}

#[tokio::test]
async fn basic_scan_for_recursive_context_without_watching_sub_context() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp.path().to_path_buf();
  let aged = SystemTime::now() - Duration::from_secs(3600);
  let future_start = SystemTime::now() + Duration::from_secs(60);

  let a_js = root.join("a.js");
  let sub = root.join("sub");
  let b_js = sub.join("b.js");
  write_with_mtime(&a_js, "a", aged);
  write_with_mtime(&b_js, "b", aged);

  let root_p = intern(&root);
  let sub_p = intern(&sub);

  // Part A: single-level `scan_directory` scans only `root` and returns `sub` to enqueue.
  let single_harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let _ = single_harness
    .update(
      (vec![], vec![]),
      (vec![root_p.clone()], vec![]),
      (vec![], vec![]),
      future_start,
    )
    .await
    .expect("register root context");

  let (events, child_dirs) = single_harness.scan_directory(&root_p, true).await;
  assert!(events.is_empty(), "unexpected events: {events:?}");
  assert_eq!(child_dirs, vec![sub_p.clone()]);

  let (files, _) = single_harness.collect_time_info_entries();
  assert!(matches!(
    find_entry(&files, &a_js),
    Some(TimeInfoEntry::Entry { .. })
  ));
  assert!(find_entry(&files, &b_js).is_none());

  let sub_state = single_harness
    .directory_state(&sub_p)
    .expect("child dw created");
  assert!(sub_state.nested_watching);
  assert!(!sub_state.has_explicit_directory_sub);
  assert_eq!(sub_state.parent_context.as_ref(), Some(&root_p));

  // Part B: `scan_directory_tree` with no explicit sub-context and `watch_recorder = None`.
  let tree_harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let delta = tree_harness
    .update(
      (vec![], vec![]),
      (vec![root_p.clone()], vec![]),
      (vec![], vec![]),
      future_start,
    )
    .await
    .expect("register root context");

  let tree_events = tree_harness
    .scan_directory_tree(delta.dirs_to_scan, true, None)
    .await;
  assert!(tree_events.is_empty(), "unexpected events: {tree_events:?}");

  let (tree_files, tree_dirs) = tree_harness.collect_time_info_entries();
  assert!(matches!(
    find_entry(&tree_files, &a_js),
    Some(TimeInfoEntry::Entry { .. })
  ));
  assert!(matches!(
    find_entry(&tree_files, &b_js),
    Some(TimeInfoEntry::Entry { .. })
  ));
  assert!(matches!(
    find_entry(&tree_dirs, &root),
    Some(TimeInfoEntry::OnlySafeTimeEntry { .. })
  ));
  assert!(matches!(
    find_entry(&tree_dirs, &sub),
    Some(TimeInfoEntry::OnlySafeTimeEntry { .. })
  ));

  let tree_sub_state = tree_harness.directory_state(&sub_p).expect("sub dw exists");
  assert_eq!(tree_sub_state.parent_context.as_ref(), Some(&root_p));
  assert!(!tree_sub_state.has_explicit_directory_sub);
  assert!(!tree_sub_state.initial_scan);
}

#[tokio::test]
async fn basic_scan_for_recursive_context_with_watching_sub_context() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp.path().to_path_buf();
  let aged = SystemTime::now() - Duration::from_secs(3600);
  let now = SystemTime::now();

  let a_js = root.join("a.js");
  let sub = root.join("sub");
  let b_js = sub.join("b.js");
  let leaf = sub.join("leaf");
  let c_js = leaf.join("c.js");

  write_with_mtime(&a_js, "a", aged);
  write_with_mtime(&b_js, "b", now);
  write_with_mtime(&c_js, "c", aged);

  let root_p = intern(&root);
  let sub_p = intern(&sub);
  let leaf_p = intern(&leaf);

  let start_time = now - Duration::from_secs(5);
  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let delta = harness
    .update(
      (vec![], vec![]),
      (vec![root_p.clone(), sub_p.clone()], vec![]),
      (vec![], vec![]),
      start_time,
    )
    .await
    .expect("register parent and sub contexts");

  let recorder = WatchOrderRecorder::default();
  let events = harness
    .scan_directory_tree(delta.dirs_to_scan, true, Some(&recorder))
    .await;

  let watched = recorder.watched_dirs();
  assert_eq!(
    watched.len(),
    3,
    "each directory must be watched once: {watched:?}"
  );
  let root_pos = watched
    .iter()
    .position(|d| d == &root_p)
    .expect("root watched");
  let sub_pos = watched
    .iter()
    .position(|d| d == &sub_p)
    .expect("sub watched");
  let leaf_pos = watched
    .iter()
    .position(|d| d == &leaf_p)
    .expect("leaf watched");
  assert!(root_pos < leaf_pos && sub_pos < leaf_pos);

  let sub_state = harness.directory_state(&sub_p).expect("sub dw exists");
  assert!(sub_state.has_explicit_directory_sub);
  assert_eq!(sub_state.parent_context.as_ref(), Some(&root_p));
  assert!(!sub_state.initial_scan);

  let leaf_state = harness.directory_state(&leaf_p).expect("leaf dw exists");
  assert!(!leaf_state.has_explicit_directory_sub);
  assert_eq!(leaf_state.parent_context.as_ref(), Some(&sub_p));
  assert!(!leaf_state.initial_scan);

  let (files, dirs) = harness.collect_time_info_entries();
  assert!(matches!(
    find_entry(&files, &a_js),
    Some(TimeInfoEntry::Entry { .. })
  ));
  assert!(matches!(
    find_entry(&files, &b_js),
    Some(TimeInfoEntry::Entry { .. })
  ));
  assert!(matches!(
    find_entry(&files, &c_js),
    Some(TimeInfoEntry::Entry { .. })
  ));
  assert!(matches!(
    find_entry(&dirs, &root),
    Some(TimeInfoEntry::OnlySafeTimeEntry { .. })
  ));
  assert!(matches!(
    find_entry(&dirs, &sub),
    Some(TimeInfoEntry::OnlySafeTimeEntry { .. })
  ));
  assert!(matches!(
    find_entry(&dirs, &leaf),
    Some(TimeInfoEntry::OnlySafeTimeEntry { .. })
  ));

  let b_changes = events
    .iter()
    .filter(|(path, kind)| path == &intern(&b_js) && *kind == FsEventKind::Change)
    .count();
  assert_eq!(
    b_changes, 1,
    "explicit sub-context must not be scanned twice: {events:?}"
  );
  assert!(
    !events
      .iter()
      .any(|(path, _)| path == &intern(&a_js) || path == &intern(&c_js))
  );
}

#[tokio::test]
async fn rescan_during_a_scan() {
  // Part A: coalesced `initial = false` rescan sets `scan_again` and re-runs immediately.
  {
    let tmp = tempfile::tempdir().expect("create tempdir");
    let root = tmp.path().to_path_buf();
    let aged = SystemTime::now() - Duration::from_secs(3600);
    let a_js = root.join("a.js");
    write_with_mtime(&a_js, "a", aged);

    let entered = ExplicitGate::new();
    let gate = ExplicitGate::new();
    let _release_guard = ReleaseOnDrop(Arc::clone(&gate));
    let paused_once = Arc::new(AtomicBool::new(false));
    let target_a = a_js.clone();
    let entered_c = Arc::clone(&entered);
    let gate_c = Arc::clone(&gate);

    let ignored = FsWatcherIgnored::Function(Arc::new(move |p: String| {
      let pause = Path::new(&p) == target_a && !paused_once.swap(true, Ordering::SeqCst);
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
    let root_p = intern(&root);
    let start_time = SystemTime::now() - Duration::from_secs(10);

    harness
      .update(
        (vec![], vec![]),
        (vec![root_p.clone()], vec![]),
        (vec![], vec![]),
        start_time,
      )
      .await
      .expect("register root context");

    let h1 = Arc::clone(&harness);
    let r1 = root_p.clone();
    let scan1 = tokio::spawn(async move { h1.scan_directory(&r1, true).await });

    tokio::time::timeout(Duration::from_secs(5), entered.wait())
      .await
      .expect("scan 1 enters ignored callback");

    assert!(
      harness
        .directory_state(&root_p)
        .expect("root dw exists")
        .scanning
    );

    let mid_scan = root.join("mid_scan.js");
    write_with_mtime(&mid_scan, "mid", SystemTime::now());

    let (events2, children2) = tokio::time::timeout(
      Duration::from_secs(2),
      harness.scan_directory(&root_p, false),
    )
    .await
    .expect("non-initial rescan during active scan returns without blocking");
    assert!(events2.is_empty());
    assert!(children2.is_empty());
    assert!(
      harness
        .directory_state(&root_p)
        .expect("root dw exists")
        .scan_again
    );

    gate.release();

    let (events1, _) = tokio::time::timeout(Duration::from_secs(5), scan1)
      .await
      .expect("scan 1 completes")
      .expect("scan 1 join succeeds");

    let state = harness.directory_state(&root_p).expect("root dw exists");
    assert!(!state.scanning);
    assert!(!state.scan_again);
    assert!(!state.initial_scan);
    assert!(events1.contains(&(intern(&mid_scan), FsEventKind::Change)));

    let (files, _) = harness.collect_time_info_entries();
    assert!(matches!(
      find_entry(&files, &a_js),
      Some(TimeInfoEntry::Entry { .. })
    ));
    assert!(matches!(
      find_entry(&files, &mid_scan),
      Some(TimeInfoEntry::Entry { .. })
    ));
  }

  // Part B: concurrent `initial = true` scan coalesces non-blockingly via `scan_again`.
  {
    let tmp = tempfile::tempdir().expect("create tempdir");
    let root = tmp.path().to_path_buf();
    let aged = SystemTime::now() - Duration::from_secs(3600);
    let a_js = root.join("a.js");
    write_with_mtime(&a_js, "a", aged);

    let entered = ExplicitGate::new();
    let gate = ExplicitGate::new();
    let _release_guard = ReleaseOnDrop(Arc::clone(&gate));
    let paused_once = Arc::new(AtomicBool::new(false));
    let target_a = a_js.clone();
    let entered_c = Arc::clone(&entered);
    let gate_c = Arc::clone(&gate);

    let ignored = FsWatcherIgnored::Function(Arc::new(move |p: String| {
      let pause = Path::new(&p) == target_a && !paused_once.swap(true, Ordering::SeqCst);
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
    let root_p = intern(&root);
    let past_start = SystemTime::now() - Duration::from_secs(5);

    harness
      .update(
        (vec![], vec![]),
        (vec![root_p.clone()], vec![]),
        (vec![], vec![]),
        past_start,
      )
      .await
      .expect("register root context");

    let h1 = Arc::clone(&harness);
    let r1 = root_p.clone();
    let scan1 = tokio::spawn(async move { h1.scan_directory(&r1, true).await });

    tokio::time::timeout(Duration::from_secs(5), entered.wait())
      .await
      .expect("scan 1 enters ignored callback");

    let during_wait = root.join("during_wait.js");
    write_with_mtime(&during_wait, "during_wait", SystemTime::now());

    let (events2, children2) = tokio::time::timeout(
      Duration::from_secs(2),
      harness.scan_directory(&root_p, true),
    )
    .await
    .expect("concurrent initial scan coalesces without blocking");
    assert!(events2.is_empty());
    assert!(children2.is_empty());
    assert!(
      harness
        .directory_state(&root_p)
        .expect("root dw exists")
        .scan_again
    );

    gate.release();

    let (events1, _) = tokio::time::timeout(Duration::from_secs(5), scan1)
      .await
      .expect("scan 1 completes")
      .expect("scan 1 join succeeds");

    assert!(events1.contains(&(intern(&during_wait), FsEventKind::Change)));
    let state = harness.directory_state(&root_p).expect("root dw exists");
    assert!(!state.scanning);
    assert!(!state.scan_again);
    let (files, _) = harness.collect_time_info_entries();
    assert!(matches!(
      find_entry(&files, &during_wait),
      Some(TimeInfoEntry::Entry { .. })
    ));
  }
}

#[tokio::test]
async fn overlapping_absent_root_is_rescanned_when_materialized_before_parent_discovery() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp.path().to_path_buf();
  let src = root.join("src");
  let packages = src.join("packages");
  let generated = packages.join("generated");
  let prepared = root.join("prepared");
  let entry = generated.join("entry.js");

  fs::create_dir_all(&packages).expect("create outer and middle dirs");
  fs::create_dir_all(&prepared).expect("create prepared dir");
  let now = SystemTime::now();
  write_with_mtime(&prepared.join("entry.js"), "module.exports = 1", now);

  let start_time = now - Duration::from_secs(5);

  let entered = ExplicitGate::new();
  let gate = ExplicitGate::new();
  let _release_guard = ReleaseOnDrop(Arc::clone(&gate));
  let paused_once = Arc::new(AtomicBool::new(false));
  let target_packages = packages.clone();
  let entered_c = Arc::clone(&entered);
  let gate_c = Arc::clone(&gate);

  let ignored = FsWatcherIgnored::Function(Arc::new(move |candidate: String| {
    let pause =
      Path::new(&candidate) == target_packages && !paused_once.swap(true, Ordering::SeqCst);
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
  let src_p = intern(&src);
  let generated_p = intern(&generated);

  let delta = harness
    .update(
      (vec![], vec![]),
      (vec![src_p.clone(), generated_p.clone()], vec![]),
      (vec![], vec![]),
      start_time,
    )
    .await
    .expect("register outer and absent child");

  let recorder = Arc::new(WatchOrderRecorder::default());
  let h_scan = Arc::clone(&harness);
  let r_scan = Arc::clone(&recorder);
  let dirs_to_scan = delta.dirs_to_scan;
  let scan_task = tokio::spawn(async move {
    h_scan
      .scan_directory_tree(dirs_to_scan, true, Some(&r_scan))
      .await
  });

  tokio::time::timeout(Duration::from_secs(5), entered.wait())
    .await
    .expect("outer scan reaches packages check");

  tokio::time::timeout(Duration::from_secs(5), async {
    while !harness
      .directory_state(&generated_p)
      .is_some_and(|st| !st.initial_scan && !st.scanning)
    {
      tokio::task::yield_now().await;
    }
  })
  .await
  .expect("absent generated root completes initial pass");

  fs::rename(&prepared, &generated).expect("materialize generated directory");
  gate.release();

  let events = tokio::time::timeout(Duration::from_secs(5), scan_task)
    .await
    .expect("tree scan finishes")
    .expect("tree scan join succeeds");

  assert!(events.contains(&(intern(&entry), FsEventKind::Change)));
  let hook_count = recorder
    .watched_dirs()
    .iter()
    .filter(|dir| *dir == &generated_p)
    .count();
  assert_eq!(
    hook_count, 2,
    "expected generated root to be hooked initially and on parent rediscovery"
  );

  let (files, dirs) = harness.collect_time_info_entries();
  assert!(matches!(
    find_entry(&dirs, &generated),
    Some(TimeInfoEntry::OnlySafeTimeEntry { .. })
  ));
  assert!(matches!(
    find_entry(&files, &entry),
    Some(TimeInfoEntry::Entry { .. })
  ));
}

#[tokio::test]
async fn attach_check_reports_outdated_and_missing_without_rescan() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp.path().to_path_buf();
  let now = SystemTime::now();
  let aged = now - Duration::from_secs(3600);

  let a_js = root.join("a.js");
  let b_js = root.join("b.js");
  let c_js = root.join("c.js");
  let missing_file = root.join("missing_file.js");
  let missing_dep = root.join("missing_dep.js");
  write_with_mtime(&a_js, "a", aged);
  write_with_mtime(&b_js, "b", now);
  write_with_mtime(&c_js, "c", aged);

  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let delta1 = harness
    .update(
      (vec![intern(&a_js)], vec![]),
      (vec![], vec![]),
      (vec![], vec![]),
      now,
    )
    .await
    .expect("register initial file");
  assert_eq!(delta1.dirs_to_scan, vec![intern(&root)]);
  let _ = harness
    .scan_directory_tree(delta1.dirs_to_scan, true, None)
    .await;

  harness.reset();
  let past_start = now - Duration::from_secs(5);
  let delta2 = harness
    .update(
      (
        vec![intern(&b_js), intern(&c_js), intern(&missing_file)],
        vec![],
      ),
      (vec![], vec![]),
      (vec![intern(&missing_dep)], vec![]),
      past_start,
    )
    .await
    .expect("attach additional targets to scanned directory");

  assert!(
    delta2.dirs_to_scan.is_empty(),
    "already-scanned directory must not be rescanned on attach: {:?}",
    delta2.dirs_to_scan
  );
  assert!(
    delta2
      .attach_events
      .contains(&(intern(&b_js), FsEventKind::Change)),
    "outdated file on attach must emit Change: {:?}",
    delta2.attach_events
  );
  assert!(
    !delta2
      .attach_events
      .iter()
      .any(|(p, _)| p == &intern(&c_js)),
    "old unchanged file on attach must not emit event: {:?}",
    delta2.attach_events
  );
  assert!(
    delta2
      .attach_events
      .contains(&(intern(&missing_file), FsEventKind::Remove)),
    "absent file with start_time <= initial_scan_finished must emit Remove: {:?}",
    delta2.attach_events
  );
  assert!(
    !delta2
      .attach_events
      .iter()
      .any(|(p, _)| p == &intern(&missing_dep)),
    "missing subscription must ignore initial-missing on attach: {:?}",
    delta2.attach_events
  );
}

#[tokio::test]
async fn initial_scan_of_unreadable_directory_emits_initial_missing_for_file_and_dir_only() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp.path().to_path_buf();
  let absent_ctx = root.join("absent_ctx");
  let absent_file = absent_ctx.join("a.js");
  let absent_missing = absent_ctx.join("m.js");

  let start = SystemTime::now() - Duration::from_secs(1);
  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let delta = harness
    .update(
      (vec![intern(&absent_file)], vec![]),
      (vec![intern(&absent_ctx)], vec![]),
      (vec![intern(&absent_missing)], vec![]),
      start,
    )
    .await
    .expect("register absent paths");

  let events = harness
    .scan_directory_tree(delta.dirs_to_scan, true, None)
    .await;

  assert!(events.contains(&(intern(&absent_ctx), FsEventKind::Remove)));
  assert!(events.contains(&(intern(&absent_file), FsEventKind::Remove)));
  assert!(!events.iter().any(|(p, _)| p == &intern(&absent_missing)));
}

#[tokio::test]
async fn upgrading_non_nested_dir_to_nested_attaches_and_scans_known_subdirs() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp.path().to_path_buf();
  let now = SystemTime::now();
  let aged = now - Duration::from_secs(3600);

  let a_js = root.join("a.js");
  let sub = root.join("sub");
  let b_js = sub.join("b.js");
  write_with_mtime(&a_js, "a", aged);
  write_with_mtime(&b_js, "b", now);

  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let delta1 = harness
    .update(
      (vec![intern(&a_js)], vec![]),
      (vec![], vec![]),
      (vec![], vec![]),
      now,
    )
    .await
    .expect("register root/a.js");
  let _ = harness
    .scan_directory_tree(delta1.dirs_to_scan, true, None)
    .await;
  assert!(harness.directory_state(&intern(&sub)).is_none());

  harness.reset();
  let start2 = now - Duration::from_secs(5);
  let delta2 = harness
    .update(
      (vec![], vec![]),
      (vec![intern(&root)], vec![]),
      (vec![], vec![]),
      start2,
    )
    .await
    .expect("upgrade root to nested watching");

  assert_eq!(delta2.dirs_to_scan, vec![intern(&sub)]);
  let events = harness
    .scan_directory_tree(delta2.dirs_to_scan, true, None)
    .await;
  assert!(events.contains(&(intern(&b_js), FsEventKind::Change)));

  let (files, dirs) = harness.collect_time_info_entries();
  assert!(matches!(
    find_entry(&files, &b_js),
    Some(TimeInfoEntry::Entry { .. })
  ));
  assert!(matches!(
    find_entry(&dirs, &sub),
    Some(TimeInfoEntry::OnlySafeTimeEntry { .. })
  ));
}

#[tokio::test]
async fn rescan_updates_recorded_file_whose_mtime_moved_on() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp.path().to_path_buf();
  let sub = root.join("sub");
  let found = sub.join("found.js");
  let initial_mtime = SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  write_with_mtime(&found, "initial", initial_mtime);

  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let delta = harness
    .update(
      (vec![], vec![]),
      (vec![intern(&root)], vec![]),
      (vec![], vec![]),
      SystemTime::now(),
    )
    .await
    .expect("register root context");
  let _ = harness
    .scan_directory_tree(delta.dirs_to_scan, true, None)
    .await;

  let moved_on =
    SystemTime::UNIX_EPOCH + Duration::from_millis(1_700_000_000_000) + Duration::from_micros(500);
  fs::File::options()
    .write(true)
    .open(&found)
    .expect("open found")
    .set_modified(moved_on)
    .expect("set moved_on mtime");

  let (events, _) = harness.scan_directory(&intern(&sub), false).await;
  assert!(events.contains(&(intern(&found), FsEventKind::Change)));

  let (files, _) = harness.collect_time_info_entries();
  assert!(matches!(
    find_entry(&files, &found),
    Some(TimeInfoEntry::Entry {
      timestamp: 1_700_000_000_001,
      ..
    })
  ));
}
