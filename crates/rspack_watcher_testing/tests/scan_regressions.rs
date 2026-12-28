use std::{
  fs,
  sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
  },
  time::{Duration, SystemTime, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
use rspack_util::time::system_time_to_millis;
use rspack_watcher::{FsEventKind, FsWatcherIgnored, TimeInfoEntry, testing::ScanHarness};
use tokio::sync::Notify;

fn intern(path: impl AsRef<Path>) -> InternedPath {
  InternedPath::from(path.as_ref())
}

fn has_event(
  events: &[(InternedPath, FsEventKind)],
  path: &InternedPath,
  kind: FsEventKind,
) -> bool {
  events.iter().any(|(p, k)| p == path && *k == kind)
}

async fn attach_and_scan(
  harness: &ScanHarness,
  files: Vec<InternedPath>,
  dirs: Vec<InternedPath>,
  missing: Vec<InternedPath>,
  start: SystemTime,
) -> (
  Vec<(InternedPath, FsEventKind)>,
  Vec<(InternedPath, FsEventKind)>,
) {
  let delta = harness
    .update((files, vec![]), (dirs, vec![]), (missing, vec![]), start)
    .await
    .expect("update watched paths");
  let scanned = harness
    .scan_directory_tree(delta.dirs_to_scan, true, None)
    .await;
  (delta.attach_events, scanned)
}

async fn scan_context(
  harness: &ScanHarness,
  dir: InternedPath,
  start: SystemTime,
) -> (
  Vec<(InternedPath, FsEventKind)>,
  Vec<(InternedPath, FsEventKind)>,
) {
  attach_and_scan(harness, vec![], vec![dir], vec![], start).await
}

async fn scan_file(
  harness: &ScanHarness,
  file: InternedPath,
  start: SystemTime,
) -> (
  Vec<(InternedPath, FsEventKind)>,
  Vec<(InternedPath, FsEventKind)>,
) {
  attach_and_scan(harness, vec![file], vec![], vec![], start).await
}

async fn tick_start(before_ms: u64, after_ms: u64) -> SystemTime {
  tokio::time::sleep(Duration::from_millis(before_ms)).await;
  let ts = SystemTime::now();
  tokio::time::sleep(Duration::from_millis(after_ms)).await;
  ts
}

fn assert_context_safe_time_ge(harness: &ScanHarness, dir: &Path, floor: SystemTime, label: &str) {
  let (_, dirs) = harness.collect_time_info_entries();
  let (_, entry) = dirs
    .iter()
    .find(|(path, _)| Path::new(path) == dir)
    .unwrap_or_else(|| panic!("missing context entry for {dir}: {dirs:?}"));
  let safe_time = match entry {
    TimeInfoEntry::OnlySafeTimeEntry { safe_time } => *safe_time,
    other => panic!("expected OnlySafeTimeEntry for {dir}, got {other:?}"),
  };
  let floor_ms = system_time_to_millis(floor);
  assert!(
    safe_time >= floor_ms,
    "{label} safe_time ({safe_time}) must advance past {floor_ms}"
  );
}

fn write_with_mtime(path: &Path, content: &str, mtime: SystemTime) {
  if let Some(parent) = path.parent() {
    fs::create_dir_all(parent).expect("create parent dir");
  }
  fs::write(path, content).expect("write file");
  fs::File::options()
    .write(true)
    .open(path)
    .expect("open written file")
    .set_modified(mtime)
    .expect("set file mtime");
}

#[tokio::test]
async fn retired_scan_completion_does_not_clear_replacement_watcher_live_updates() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp.path().assert_utf8().to_path_buf();
  let marker = root.join("scan-marker");
  let live_child = root.join("live-child");
  fs::write(&marker, b"ready").expect("write marker");

  let entered = [Arc::new(Notify::new()), Arc::new(Notify::new())];
  let release = [Arc::new(Notify::new()), Arc::new(Notify::new())];
  let calls = Arc::new(AtomicUsize::new(0));
  let target = marker.clone();
  let entered_cb = entered.clone();
  let release_cb = release.clone();

  let ignored = FsWatcherIgnored::Function(Arc::new(move |candidate: String| {
    let slot = (Path::new(&candidate) == target).then(|| calls.fetch_add(1, Ordering::AcqRel));
    let entered = entered_cb.clone();
    let release = release_cb.clone();
    Box::pin(async move {
      if let Some(idx @ 0..=1) = slot {
        entered[idx].notify_one();
        release[idx].notified().await;
      }
      false
    })
  }));

  let harness = Arc::new(ScanHarness::new(ignored, false));
  let root_p = intern(&root);
  let leaf_p = intern(&live_child);

  harness
    .update(
      (vec![], vec![]),
      (vec![root_p.clone()], vec![]),
      (vec![], vec![]),
      SystemTime::now(),
    )
    .await
    .expect("register first context");

  let h1 = Arc::clone(&harness);
  let r1 = root_p.clone();
  let first_scan = tokio::spawn(async move { h1.scan_directory(&r1, true).await });
  tokio::time::timeout(Duration::from_secs(5), entered[0].notified())
    .await
    .expect("first scan reaches predicate");

  harness.reset();
  harness
    .update(
      (vec![], vec![]),
      (vec![], vec![root_p.clone()]),
      (vec![], vec![]),
      SystemTime::now(),
    )
    .await
    .expect("unsubscribe context");
  harness.reset();
  harness
    .update(
      (vec![], vec![]),
      (vec![root_p.clone()], vec![]),
      (vec![], vec![]),
      SystemTime::now(),
    )
    .await
    .expect("resubscribe context");

  let h2 = Arc::clone(&harness);
  let r2 = root_p.clone();
  let second_scan = tokio::spawn(async move { h2.scan_directory(&r2, true).await });
  tokio::time::timeout(Duration::from_secs(5), entered[1].notified())
    .await
    .expect("replacement scan reaches predicate");

  fs::create_dir(&live_child).expect("create live child");
  let meta = fs::metadata(&live_child).expect("stat live child");
  let birth = meta
    .created()
    .or_else(|_| meta.modified())
    .expect("live child birthtime");
  assert!(harness.record_discovered_directory(&leaf_p, birth, meta.modified().ok(), false));

  // Complete the retired scan before the replacement scan; the replacement's
  // `scanning` flag and `live_updated_during_scan` protection must remain intact.
  release[0].notify_one();
  tokio::time::timeout(Duration::from_secs(5), first_scan)
    .await
    .expect("retired scan finishes")
    .expect("retired scan join succeeds");

  assert!(
    harness
      .directory_state(&root_p)
      .expect("replacement dw exists")
      .scanning
  );

  release[1].notify_one();
  tokio::time::timeout(Duration::from_secs(5), second_scan)
    .await
    .expect("replacement scan finishes")
    .expect("replacement scan join succeeds");

  let (_, dirs) = harness.collect_time_info_entries();
  assert!(
    dirs.iter().any(|(name, entry)| {
      name == leaf_p.as_str() && matches!(entry, TimeInfoEntry::OnlySafeTimeEntry { .. })
    }),
    "live child directory created during replacement scan must be preserved"
  );
}

#[tokio::test]
async fn non_initial_context_rescan_does_not_reemit_unchanged_missing_file() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp.path().assert_utf8().to_path_buf();
  let optional = root.join("optional.js");
  let marker = root.join("marker.js");
  let aged = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  write_with_mtime(&optional, "optional", aged);

  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let root_p = intern(&root);
  let optional_p = intern(&optional);
  let marker_p = intern(&marker);

  let (_, initial_events) = attach_and_scan(
    &harness,
    vec![],
    vec![root_p.clone()],
    vec![optional_p.clone()],
    SystemTime::now(),
  )
  .await;
  assert!(
    !initial_events.iter().any(|(p, _)| p == &optional_p),
    "initial scan must not report aged optional.js"
  );

  let (first_rescan, _) = harness.scan_directory(&root_p, false).await;
  assert!(
    !first_rescan.iter().any(|(p, _)| p == &optional_p),
    "first non-initial rescan must not emit spurious Change for unchanged optional.js"
  );

  fs::write(&marker, b"change").expect("write marker");
  let (second_rescan, _) = harness.scan_directory(&root_p, false).await;
  assert!(
    !second_rescan.iter().any(|(p, _)| p == &optional_p),
    "second non-initial rescan must not emit spurious Change for unchanged optional.js"
  );
  assert!(
    has_event(&second_rescan, &marker_p, FsEventKind::Change),
    "new marker.js should still be discovered"
  );
}

fn set_dir_modified(path: &Path, mtime: SystemTime) {
  let mut options = fs::File::options();
  #[cfg(windows)]
  {
    use std::os::windows::fs::OpenOptionsExt;
    options.write(true).custom_flags(0x0200_0000);
  }
  #[cfg(not(windows))]
  options.read(true);
  options
    .open(path)
    .expect("open directory")
    .set_modified(mtime)
    .expect("set directory mtime");
}

#[tokio::test]
async fn restored_missing_directory_with_preserved_old_mtime_emits_change() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp.path().assert_utf8().to_path_buf();
  let src = root.join("src");
  let restored = src.join("restored");
  fs::create_dir_all(&src).expect("create src dir");

  let aged = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  tokio::time::sleep(Duration::from_millis(25)).await;
  let start = SystemTime::now();
  tokio::time::sleep(Duration::from_millis(25)).await;

  fs::create_dir(&restored).expect("create restored directory after start_time");
  set_dir_modified(&restored, aged);
  // Some filesystems (e.g. macOS APFS) clamp `birthtime` down when mutating `mtime`.
  let preserves_newer_birthtime = fs::metadata(&restored)
    .and_then(|meta| meta.created())
    .is_ok_and(|birth| birth >= start);

  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let src_p = intern(&src);
  let restored_p = intern(&restored);

  let (_, events) = attach_and_scan(
    &harness,
    vec![],
    vec![src_p],
    vec![restored_p.clone()],
    start,
  )
  .await;

  let change_count = events
    .iter()
    .filter(|(p, kind)| p == &restored_p && *kind == FsEventKind::Change)
    .count();
  if preserves_newer_birthtime {
    assert_eq!(
      change_count, 1,
      "restored missing directory with new birthtime must emit exactly one Change event"
    );
  } else {
    assert!(change_count <= 1);
  }
}

#[tokio::test]
async fn initial_context_scan_notifies_when_missing_dir_already_reported_before_context_watch() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp.path().assert_utf8().to_path_buf();
  let src = root.join("src");
  let pages = src.join("pages");
  let target = pages.join("restored");
  fs::create_dir_all(&pages).expect("create pages dir");

  let aged = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let src_p = intern(&src);
  let pages_p = intern(&pages);
  let target_p = intern(&target);

  let (_, initial_missing) = attach_and_scan(
    &harness,
    vec![],
    vec![],
    vec![target_p.clone()],
    SystemTime::now(),
  )
  .await;
  assert!(
    initial_missing.is_empty(),
    "initially absent missing target should not emit Remove"
  );

  tokio::time::sleep(Duration::from_millis(25)).await;
  let start = SystemTime::now();
  tokio::time::sleep(Duration::from_millis(25)).await;

  fs::create_dir(&target).expect("create restored directory after start");
  set_dir_modified(&target, aged);

  let (rescan_events, _) = harness.scan_directory(&pages_p, false).await;
  assert!(
    has_event(&rescan_events, &target_p, FsEventKind::Change),
    "rescan of pages must notify when missing directory appears"
  );

  harness.reset();
  let (_, context_events) = attach_and_scan(&harness, vec![], vec![src_p], vec![], start).await;
  assert!(
    has_event(&context_events, &target_p, FsEventKind::Change),
    "initial ancestor context attach must surface restored dir safe time >= start"
  );
}

#[tokio::test]
async fn adding_parent_context_does_not_replay_retained_file_modified_before_second_start() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let catalog = tmp.path().assert_utf8().join("catalog");
  let entry = catalog.join("entry.js");
  let second_start = SystemTime::now();
  let first_start = second_start - Duration::from_secs(120);
  let mtime = second_start - Duration::from_secs(60);

  write_with_mtime(&entry, "first", mtime);
  set_dir_modified(&catalog, mtime);

  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let catalog_p = intern(&catalog);
  let entry_p = intern(&entry);

  let (_, initial_events) =
    attach_and_scan(&harness, vec![entry_p.clone()], vec![], vec![], first_start).await;
  assert!(
    has_event(&initial_events, &entry_p, FsEventKind::Change),
    "first registration should report entry.js modified after first_start"
  );

  harness.reset();
  let second = harness
    .update(
      (vec![], vec![]),
      (vec![catalog_p.clone()], vec![]),
      (vec![], vec![]),
      second_start,
    )
    .await
    .expect("add parent catalog context");
  assert!(second.added_files.is_empty());
  assert!(second.dirs_to_scan.is_empty());
  assert!(
    !second.attach_events.iter().any(|(p, _)| p == &entry_p),
    "attaching parent context must not replay retained entry.js modified before second_start"
  );

  tokio::time::sleep(Duration::from_millis(10)).await;
  fs::write(&entry, "real edit").expect("write real edit");
  let (control_events, _) = harness.scan_directory(&catalog_p, false).await;
  assert!(
    has_event(&control_events, &entry_p, FsEventKind::Change),
    "subsequent real edit after context registration must still be detected"
  );
}

#[tokio::test]
async fn recovery_scan_does_not_remove_file_created_and_subscribed_during_scan() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let base = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let watched = base.join("project");
  let ready = base.join("prepared");
  fs::create_dir(&watched).expect("create project dir");
  fs::create_dir(&ready).expect("create prepared dir");
  fs::write(ready.join("scan-marker"), b"marker").expect("write scan marker");

  let generated = watched.join("generated");
  let switch = watched.join("switch.js");
  let new_file = generated.join("new.js");
  let marker = generated.join("scan-marker");
  let old_time = SystemTime::now() - Duration::from_secs(90);
  write_with_mtime(&switch, "old", old_time);

  let entered = Arc::new(Notify::new());
  let release = Arc::new(Notify::new());
  let paused_once = Arc::new(AtomicBool::new(false));
  let marker_target = marker.clone();
  let entered_cb = Arc::clone(&entered);
  let release_cb = Arc::clone(&release);

  let ignored = FsWatcherIgnored::Function(Arc::new(move |candidate: String| {
    let pause = Path::new(&candidate) == marker_target && !paused_once.swap(true, Ordering::AcqRel);
    let entered = Arc::clone(&entered_cb);
    let release = Arc::clone(&release_cb);
    Box::pin(async move {
      if pause {
        entered.notify_one();
        release.notified().await;
      }
      false
    })
  }));

  let harness = Arc::new(ScanHarness::new(ignored, false));
  let switch_p = intern(&switch);
  let generated_p = intern(&generated);
  let new_file_p = intern(&new_file);
  let start = SystemTime::now();

  let _ = attach_and_scan(
    &harness,
    vec![switch_p],
    vec![generated_p.clone()],
    vec![],
    start,
  )
  .await;

  fs::rename(&ready, &generated).expect("materialize generated directory");
  let h_scan = Arc::clone(&harness);
  let root_scan = generated_p.clone();
  let recovery = tokio::spawn(async move {
    h_scan
      .scan_directory_tree(vec![root_scan], false, None)
      .await
  });

  tokio::time::timeout(Duration::from_secs(4), entered.notified())
    .await
    .expect("recovery scan reaches scan-marker check after read_dir");

  fs::write(&new_file, "generated").expect("create generated/new.js during recovery scan");
  harness.reset();
  let rebuild_delta = harness
    .update(
      (vec![new_file_p.clone()], vec![]),
      (vec![], vec![]),
      (vec![], vec![]),
      start,
    )
    .await
    .expect("subscribe generated/new.js while retaining generated context");
  assert!(rebuild_delta.dirs_to_scan.is_empty());
  assert!(
    !has_event(
      &rebuild_delta.attach_events,
      &new_file_p,
      FsEventKind::Remove
    ),
    "attach during active scan must not emit premature Remove"
  );

  release.notify_one();
  let recovery_events = tokio::time::timeout(Duration::from_secs(4), recovery)
    .await
    .expect("recovery scan completes")
    .expect("recovery scan join succeeds");

  assert!(new_file.is_file(), "generated/new.js remains on disk");
  assert!(
    !has_event(&recovery_events, &new_file_p, FsEventKind::Remove),
    "recovery scan must not emit Remove for file created and subscribed mid-scan: {recovery_events:?}"
  );

  tokio::time::sleep(Duration::from_millis(60)).await;
  fs::write(&new_file, "real edit").expect("edit generated/new.js");
  let (edit_events, _) = harness.scan_directory(&generated_p, false).await;
  assert!(
    has_event(&edit_events, &new_file_p, FsEventKind::Change),
    "subsequent edit to generated/new.js must be reported: {edit_events:?}"
  );

  fs::remove_file(&new_file).expect("remove generated/new.js");
  let (delete_events, _) = harness.scan_directory(&generated_p, false).await;
  assert!(
    has_event(&delete_events, &new_file_p, FsEventKind::Remove),
    "subsequent deletion of generated/new.js must emit Remove: {delete_events:?}"
  );
}

#[tokio::test]
async fn first_directory_subscription_catches_pre_register_sibling_removal() {
  let aged = SystemTime::now() - Duration::from_secs(60);

  for remove_empty_subdir in [false, true] {
    let tmp = tempfile::tempdir().expect("create tempdir");
    let root = tmp
      .path()
      .canonicalize()
      .expect("canonicalize tempdir")
      .assert_utf8();
    let templates = root.join("templates");
    let keep = templates.join("keep.txt");
    let template_file = templates.join("a.html");
    let empty_subdir = templates.join("sub");
    fs::create_dir(&templates).expect("create templates");
    write_with_mtime(&keep, "keep", aged);
    if remove_empty_subdir {
      fs::create_dir(&empty_subdir).expect("create templates/sub");
    } else {
      write_with_mtime(&template_file, "<a>hello</a>", aged);
    }

    let harness = ScanHarness::new(FsWatcherIgnored::None, false);
    let templates_p = intern(&templates);
    let _ = scan_file(&harness, intern(&keep), aged).await;

    let round2_start = tick_start(40, 20).await;

    if remove_empty_subdir {
      fs::remove_dir(&empty_subdir).expect("remove templates/sub");
    } else {
      fs::remove_file(&template_file).expect("remove templates/a.html");
    }
    let _ = harness.scan_directory(&templates_p, false).await;

    harness.reset();
    let (attach_events, _) = scan_context(&harness, templates_p.clone(), round2_start).await;
    assert!(
      has_event(&attach_events, &templates_p, FsEventKind::Change),
      "first directory subscription must emit Change after pre-register removal (remove_empty_subdir={remove_empty_subdir}): {attach_events:?}"
    );
  }
}

#[tokio::test]
async fn bulk_removal_eviction_still_reports_pre_register_file_removal() {
  let aged = SystemTime::now() - Duration::from_secs(60);
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let dir = root.join("dir");
  let keep = dir.join("keep.txt");
  let target = dir.join("target.txt");
  let never = dir.join("never-existed.txt");
  fs::create_dir(&dir).expect("create dir");
  write_with_mtime(&keep, "keep", aged);
  write_with_mtime(&target, "target", aged);
  let extras: Vec<_> = (0..1024)
    .map(|idx| {
      let path = dir.join(format!("extra-{idx}.txt"));
      write_with_mtime(&path, "extra", aged);
      path
    })
    .collect();

  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let dir_p = intern(&dir);
  let target_p = intern(&target);
  let never_p = intern(&never);
  let _ = scan_file(&harness, intern(&keep), aged).await;

  let round2_start = tick_start(40, 20).await;

  fs::remove_file(&target).expect("remove target.txt");
  for extra in &extras {
    fs::remove_file(extra).expect("remove extra sibling");
  }
  let _ = harness.scan_directory(&dir_p, false).await;

  harness.reset();
  let (round2_attach, _) = scan_file(&harness, target_p.clone(), round2_start).await;
  assert!(
    has_event(&round2_attach, &target_p, FsEventKind::Remove),
    "first file subscription must still emit Remove after removed_times eviction: {round2_attach:?}"
  );

  let round3_start = tick_start(40, 10).await;
  harness.reset();
  let (round3_attach, _) = scan_file(&harness, never_p.clone(), round3_start).await;
  assert!(
    !has_event(&round3_attach, &never_p, FsEventKind::Remove),
    "later build after eviction must not emit spurious Remove for nonexistent file: {round3_attach:?}"
  );
}

#[tokio::test]
async fn missing_directory_renamed_with_newer_mtime_emits_change() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp.path().assert_utf8().to_path_buf();
  let staged = root.join("staged");
  let generated = root.join("generated");
  fs::create_dir(&staged).expect("create staging dir before build");

  let start = tick_start(40, 40).await;

  let now = SystemTime::now();
  write_with_mtime(&staged.join("index.txt"), "new", now);
  set_dir_modified(&staged, now);
  fs::rename(&staged, &generated).expect("rename staging dir into target");

  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let generated_p = intern(&generated);
  let (_, events) =
    attach_and_scan(&harness, vec![], vec![], vec![generated_p.clone()], start).await;
  assert!(
    has_event(&events, &generated_p, FsEventKind::Change),
    "renamed directory with newer mtime must emit Change for missing target: {events:?}"
  );
}

#[tokio::test]
async fn context_scan_deletion_advances_root_safe_time() {
  let aged = SystemTime::now() - Duration::from_secs(60);

  for nested in [false, true] {
    let tmp = tempfile::tempdir().expect("create tempdir");
    let root = tmp
      .path()
      .canonicalize()
      .expect("canonicalize tempdir")
      .assert_utf8();
    let templates = root.join("templates");
    let sub = templates.join("sub");
    let keep = templates.join("keep.txt");
    let page = if nested { &sub } else { &templates }.join("page.html");
    if nested {
      fs::create_dir_all(&sub).expect("create templates/sub");
    } else {
      fs::create_dir(&templates).expect("create templates");
    }
    write_with_mtime(&keep, "keep", aged);
    write_with_mtime(&page, "page", aged);
    if nested {
      set_dir_modified(&sub, aged);
    }
    set_dir_modified(&templates, aged);

    let start = tick_start(40, 40).await;
    if nested {
      fs::write(&keep, "updated").expect("update keep.txt");
      tokio::time::sleep(Duration::from_millis(40)).await;
    }

    let read_at = tick_start(40, 40).await;
    fs::remove_file(&page).expect("remove page.html");

    let harness = ScanHarness::new(FsWatcherIgnored::None, false);
    let templates_p = intern(&templates);
    let expected_changed = if nested {
      intern(&sub)
    } else {
      templates_p.clone()
    };
    let (_, events) = scan_context(&harness, templates_p, start).await;
    assert!(
      has_event(&events, &expected_changed, FsEventKind::Change),
      "context scan deletion must emit Change (nested={nested}): {events:?}"
    );
    assert_context_safe_time_ge(&harness, &templates, read_at, "root context");
  }
}

#[tokio::test]
async fn promoting_file_only_directory_advances_context_safe_time() {
  let aged = SystemTime::now() - Duration::from_secs(60);
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let templates = root.join("templates");
  let keep = templates.join("keep.txt");
  fs::create_dir(&templates).expect("create templates");
  write_with_mtime(&keep, "keep", aged);
  set_dir_modified(&templates, aged);

  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let templates_p = intern(&templates);
  let _ = scan_file(&harness, intern(&keep), aged).await;

  let round2_start = tick_start(40, 40).await;
  set_dir_modified(&templates, SystemTime::now());

  harness.reset();
  let (attach_events, _) = scan_context(&harness, templates_p.clone(), round2_start).await;
  assert!(
    has_event(&attach_events, &templates_p, FsEventKind::Change),
    "promoting file-only directory must emit Change: {attach_events:?}"
  );
  assert_context_safe_time_ge(&harness, &templates, round2_start, "promoted context");
}

#[tokio::test]
async fn warm_nested_subdir_attach_deletion_advances_root_safe_time() {
  let aged = SystemTime::now() - Duration::from_secs(60);
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let templates = root.join("templates");
  let sub = templates.join("sub");
  let keep = sub.join("keep.txt");
  let page = sub.join("page.html");
  fs::create_dir_all(&sub).expect("create templates/sub");
  write_with_mtime(&keep, "keep", aged);
  write_with_mtime(&page, "page", aged);
  set_dir_modified(&sub, aged);
  set_dir_modified(&templates, aged);

  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let templates_p = intern(&templates);
  let sub_p = intern(&sub);
  let _ = scan_file(&harness, intern(&keep), aged).await;

  let round2_start = tick_start(40, 40).await;
  fs::remove_file(&page).expect("remove templates/sub/page.html");

  harness.reset();
  let (mut events, scanned) = scan_context(&harness, templates_p, round2_start).await;
  events.extend(scanned);
  assert!(
    has_event(&events, &sub_p, FsEventKind::Change),
    "warm nested subdir deletion must emit Change: {events:?}"
  );
  assert_context_safe_time_ge(&harness, &templates, round2_start, "root context");
}

#[tokio::test]
async fn initial_context_scan_new_empty_subdir_advances_context_safe_time() {
  let aged = SystemTime::now() - Duration::from_secs(60);
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let templates = root.join("templates");
  let keep = templates.join("keep.txt");
  let sub = templates.join("sub");
  fs::create_dir(&templates).expect("create templates");
  write_with_mtime(&keep, "keep", aged);
  set_dir_modified(&templates, aged);

  let start = tick_start(40, 40).await;
  fs::create_dir(&sub).expect("create empty subdir");
  set_dir_modified(&templates, aged);

  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let templates_p = intern(&templates);
  let sub_p = intern(&sub);
  let (_, events) = scan_context(&harness, templates_p, start).await;
  assert!(
    has_event(&events, &sub_p, FsEventKind::Change),
    "new empty subdir during initial scan must emit Change: {events:?}"
  );
  assert_context_safe_time_ge(&harness, &templates, start, "parent context");
}

#[tokio::test]
async fn attach_during_incremental_scan_reports_cached_file_change() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let dir = root.join("dir");
  let a = dir.join("a.js");
  let b = dir.join("b.js");
  let marker = dir.join("scan-marker");
  fs::create_dir(&dir).expect("create dir");

  let older_start = tick_start(40, 40).await;
  let file_mtime = SystemTime::now();
  write_with_mtime(&a, "a", file_mtime);
  write_with_mtime(&b, "b", file_mtime);
  fs::write(&marker, "ready").expect("write marker");

  let entered = Arc::new(Notify::new());
  let release = Arc::new(Notify::new());
  let marker_checks = Arc::new(AtomicUsize::new(0));
  let marker_target = marker.clone();
  let entered_cb = Arc::clone(&entered);
  let release_cb = Arc::clone(&release);
  let checks_cb = Arc::clone(&marker_checks);

  let ignored = FsWatcherIgnored::Function(Arc::new(move |candidate: String| {
    let pause =
      Path::new(&candidate) == marker_target && checks_cb.fetch_add(1, Ordering::AcqRel) == 1;
    let entered = Arc::clone(&entered_cb);
    let release = Arc::clone(&release_cb);
    Box::pin(async move {
      if pause {
        entered.notify_one();
        release.notified().await;
      }
      false
    })
  }));

  let harness = Arc::new(ScanHarness::new(ignored, false));
  let dir_p = intern(&dir);
  let a_p = intern(&a);
  let b_p = intern(&b);

  let _ = scan_file(&harness, a_p, file_mtime).await;

  let h_scan = Arc::clone(&harness);
  let dir_scan = dir_p.clone();
  let incremental = tokio::spawn(async move {
    h_scan
      .scan_directory_tree(vec![dir_scan], false, None)
      .await
  });

  tokio::time::timeout(Duration::from_secs(4), entered.notified())
    .await
    .expect("incremental scan pauses at scan-marker");

  let delta_entry = harness
    .update(
      (vec![b_p.clone()], vec![]),
      (vec![], vec![]),
      (vec![], vec![]),
      older_start,
    )
    .await
    .expect("attach b.js during active incremental scan");
  assert!(
    has_event(&delta_entry.attach_events, &b_p, FsEventKind::Change),
    "attach of cached file during active incremental scan must emit Change: {:?}",
    delta_entry.attach_events
  );

  let delta_dir = harness
    .update(
      (vec![], vec![]),
      (vec![dir_p.clone()], vec![]),
      (vec![], vec![]),
      older_start,
    )
    .await
    .expect("attach dir during active incremental scan");
  assert!(
    has_event(&delta_dir.attach_events, &b_p, FsEventKind::Change),
    "attach of initialized dir during active incremental scan must emit Change for cached file: {:?}",
    delta_dir.attach_events
  );

  release.notify_one();
  let _ = tokio::time::timeout(Duration::from_secs(4), incremental)
    .await
    .expect("incremental scan completes")
    .expect("incremental scan join succeeds");
}
