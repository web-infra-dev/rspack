use std::{
  fs,
  path::Path,
  sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
  },
  time::{Duration, SystemTime, UNIX_EPOCH},
};

use rspack_paths::InternedPath;
use rspack_watcher::{FsEventKind, FsWatcherIgnored, TimeInfoEntry, testing::ScanHarness};
use tokio::sync::Notify;

fn intern(path: impl AsRef<Path>) -> InternedPath {
  InternedPath::from(path.as_ref())
}

fn millis_since_epoch(time: SystemTime) -> u64 {
  time
    .duration_since(UNIX_EPOCH)
    .expect("time after epoch")
    .as_millis() as u64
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
  let root = tmp.path().to_path_buf();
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
  let first_scan = tokio::spawn(async move { h1.scan_directory(&r1, true, false, None).await });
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
  let second_scan = tokio::spawn(async move { h2.scan_directory(&r2, true, false, None).await });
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
      name == &leaf_p.to_string_lossy() && matches!(entry, TimeInfoEntry::OnlySafeTimeEntry { .. })
    }),
    "live child directory created during replacement scan must be preserved"
  );
}

#[tokio::test]
async fn non_initial_context_rescan_does_not_reemit_unchanged_missing_file() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp.path().to_path_buf();
  let optional = root.join("optional.js");
  let marker = root.join("marker.js");
  let aged = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  write_with_mtime(&optional, "optional", aged);

  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let root_p = intern(&root);
  let optional_p = intern(&optional);
  let marker_p = intern(&marker);
  let start = SystemTime::now();
  let start_ms = millis_since_epoch(start);

  harness
    .update(
      (vec![], vec![]),
      (vec![root_p.clone()], vec![]),
      (vec![optional_p.clone()], vec![]),
      start,
    )
    .await
    .expect("register context and missing file");

  let (initial_events, _) = harness
    .scan_directory(&root_p, true, false, Some(start_ms))
    .await;
  assert!(
    !initial_events.iter().any(|(p, _)| p == &optional_p),
    "initial scan must not report aged optional.js"
  );

  let (first_rescan, _) = harness
    .scan_directory(&root_p, false, false, Some(start_ms))
    .await;
  assert!(
    !first_rescan.iter().any(|(p, _)| p == &optional_p),
    "first non-initial rescan must not emit spurious Create for unchanged optional.js"
  );

  fs::write(&marker, b"change").expect("write marker");
  let (second_rescan, _) = harness
    .scan_directory(&root_p, false, false, Some(start_ms))
    .await;
  assert!(
    !second_rescan.iter().any(|(p, _)| p == &optional_p),
    "second non-initial rescan must not emit spurious Create for unchanged optional.js"
  );
  assert!(
    second_rescan
      .iter()
      .any(|(p, kind)| p == &marker_p && *kind == FsEventKind::Change),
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
async fn restored_missing_directory_with_preserved_old_mtime_emits_create() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp.path().to_path_buf();
  let src = root.join("src");
  let restored = src.join("restored");
  fs::create_dir_all(&src).expect("create src dir");

  let aged = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  tokio::time::sleep(Duration::from_millis(25)).await;
  let start = SystemTime::now();
  let start_ms = millis_since_epoch(start);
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

  let delta = harness
    .update(
      (vec![], vec![]),
      (vec![src_p.clone()], vec![]),
      (vec![restored_p.clone()], vec![]),
      start,
    )
    .await
    .expect("register context and restored missing directory");

  let mut events = harness
    .scan_directory_tree(delta.added_directories, true, false, Some(start_ms), None)
    .await;
  events.extend(
    harness
      .scan_added_targets(delta.added_files, delta.added_missing, start)
      .await,
  );

  let create_count = events
    .iter()
    .filter(|(p, kind)| p == &restored_p && *kind == FsEventKind::Create)
    .count();
  if preserves_newer_birthtime {
    assert_eq!(
      create_count, 1,
      "restored missing directory with new birthtime must emit exactly one Create event"
    );
  } else {
    assert!(create_count <= 1);
  }
}

#[tokio::test]
async fn initial_context_scan_notifies_when_missing_dir_already_reported_before_context_watch() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp.path().to_path_buf();
  let src = root.join("src");
  let pages = src.join("pages");
  let target = pages.join("restored");
  fs::create_dir_all(&pages).expect("create pages dir");

  let aged = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let src_p = intern(&src);
  let target_p = intern(&target);

  let before_start = SystemTime::now();
  let missing_delta = harness
    .update(
      (vec![], vec![]),
      (vec![], vec![]),
      (vec![target_p.clone()], vec![]),
      before_start,
    )
    .await
    .expect("register missing target");
  let initial_missing = harness
    .scan_added_targets(
      missing_delta.added_files,
      missing_delta.added_missing,
      before_start,
    )
    .await;
  assert!(
    initial_missing.is_empty(),
    "initially absent missing target should not emit Remove"
  );

  tokio::time::sleep(Duration::from_millis(25)).await;
  let start = SystemTime::now();
  let start_ms = millis_since_epoch(start);
  tokio::time::sleep(Duration::from_millis(25)).await;

  fs::create_dir(&target).expect("create restored directory after start");
  set_dir_modified(&target, aged);
  let preserves_newer_birthtime = fs::metadata(&target)
    .and_then(|meta| meta.created())
    .is_ok_and(|birth| birth >= start);

  let pre_events = harness
    .scan_added_targets(vec![], vec![target_p.clone()], start)
    .await;

  harness.reset();
  let ctx_delta = harness
    .update(
      (vec![], vec![]),
      (vec![src_p.clone()], vec![]),
      (vec![], vec![]),
      start,
    )
    .await
    .expect("register ancestor context");
  let context_events = harness
    .scan_directory_tree(
      ctx_delta.added_directories,
      true,
      false,
      Some(start_ms),
      None,
    )
    .await;

  if preserves_newer_birthtime {
    assert!(
      pre_events
        .iter()
        .any(|(p, kind)| p == &target_p && *kind == FsEventKind::Create),
      "pre-context scan should record Directory(Some(aged)) and emit Create"
    );
    assert!(
      context_events
        .iter()
        .any(|(p, kind)| p == &target_p && *kind == FsEventKind::Create),
      "initial context scan must still notify when missing dir already reported before context watch"
    );
  }
}

#[tokio::test]
async fn adding_parent_context_does_not_replay_retained_file_modified_before_second_start() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let catalog = tmp.path().join("catalog");
  let entry = catalog.join("entry.js");
  let second_start = SystemTime::now();
  let first_start = second_start - Duration::from_secs(120);
  let mtime = second_start - Duration::from_secs(60);

  write_with_mtime(&entry, "first", mtime);
  set_dir_modified(&catalog, mtime);

  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let catalog_p = intern(&catalog);
  let entry_p = intern(&entry);

  let first = harness
    .update(
      (vec![entry_p.clone()], vec![]),
      (vec![], vec![]),
      (vec![], vec![]),
      first_start,
    )
    .await
    .expect("register initial entry file");
  let initial_events = harness
    .scan_added_targets(first.added_files, first.added_missing, first_start)
    .await;
  assert!(
    initial_events
      .iter()
      .any(|(p, kind)| p == &entry_p && *kind == FsEventKind::Change),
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

  let second_start_ms = millis_since_epoch(second_start);
  let context_events = harness
    .scan_directory_tree(
      second.added_directories,
      true,
      false,
      Some(second_start_ms),
      None,
    )
    .await;
  assert!(
    !context_events.iter().any(|(p, _)| p == &entry_p),
    "initial parent context scan must not replay retained entry.js modified before second_start"
  );

  tokio::time::sleep(Duration::from_millis(10)).await;
  fs::write(&entry, "real edit").expect("write real edit");
  let (control_events, _) = harness
    .scan_directory(&catalog_p, false, true, Some(second_start_ms))
    .await;
  assert!(
    control_events
      .iter()
      .any(|(p, kind)| p == &entry_p && *kind == FsEventKind::Change),
    "subsequent real edit after context registration must still be detected"
  );
}

#[tokio::test]
async fn recovery_scan_does_not_remove_file_created_and_subscribed_during_scan() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let base = tmp.path().canonicalize().expect("canonicalize tempdir");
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

  let initial = harness
    .update(
      (vec![switch_p.clone()], vec![]),
      (vec![generated_p.clone()], vec![]),
      (vec![], vec![]),
      start,
    )
    .await
    .expect("register switch and absent generated context");
  let _ = harness
    .scan_directory_tree(initial.added_directories, true, false, None, None)
    .await;

  fs::rename(&ready, &generated).expect("materialize generated directory");
  let h_scan = Arc::clone(&harness);
  let root_scan = generated_p.clone();
  let recovery = tokio::spawn(async move {
    h_scan
      .scan_directory_tree(vec![root_scan], false, true, None, None)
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
  let _ = harness
    .scan_added_targets(
      rebuild_delta.added_files,
      rebuild_delta.added_missing,
      start,
    )
    .await;

  release.notify_one();
  let recovery_events = tokio::time::timeout(Duration::from_secs(4), recovery)
    .await
    .expect("recovery scan completes")
    .expect("recovery scan join succeeds");

  assert!(new_file.is_file(), "generated/new.js remains on disk");
  assert!(
    !recovery_events
      .iter()
      .any(|(path, kind)| path == &new_file_p && *kind == FsEventKind::Remove),
    "recovery scan must not emit Remove for file created and subscribed mid-scan: {recovery_events:?}"
  );

  tokio::time::sleep(Duration::from_millis(60)).await;
  fs::write(&new_file, "real edit").expect("edit generated/new.js");
  let (edit_events, _) = harness
    .scan_directory(&generated_p, false, true, None)
    .await;
  assert!(
    edit_events
      .iter()
      .any(|(path, kind)| path == &new_file_p && *kind != FsEventKind::Remove),
    "subsequent edit to generated/new.js must be reported: {edit_events:?}"
  );

  fs::remove_file(&new_file).expect("remove generated/new.js");
  let (delete_events, _) = harness
    .scan_directory(&generated_p, false, true, None)
    .await;
  assert!(
    delete_events
      .iter()
      .any(|(path, kind)| path == &new_file_p && *kind == FsEventKind::Remove),
    "subsequent deletion of generated/new.js must emit Remove: {delete_events:?}"
  );
}
