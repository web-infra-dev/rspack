use std::{
  fs,
  path::Path,
  time::{Duration, SystemTime},
};

use rspack_paths::InternedPath;
use rspack_util::time::system_time_to_millis;
use rspack_watcher::{FsEventKind, FsWatcherIgnored, TimeInfoEntry, testing::ScanHarness};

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
    .expect("open written file")
    .set_modified(mtime)
    .expect("set file mtime");
}

fn set_dir_modified(path: &Path, mtime: SystemTime) {
  let mut options = fs::OpenOptions::new();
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

fn context_safe_time(dirs: &[(String, TimeInfoEntry)], dir: &Path) -> u64 {
  let (_, entry) = dirs
    .iter()
    .find(|(path, _)| Path::new(path) == dir)
    .unwrap_or_else(|| panic!("missing context entry for {}: {dirs:?}", dir.display()));
  match entry {
    TimeInfoEntry::OnlySafeTimeEntry { safe_time } => *safe_time,
    other => panic!(
      "expected OnlySafeTimeEntry for {}, got {other:?}",
      dir.display()
    ),
  }
}

#[tokio::test]
async fn initial_context_scan_deletion_advances_context_safe_time() {
  let aged = SystemTime::now() - Duration::from_secs(60);
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp.path().canonicalize().expect("canonicalize tempdir");
  let templates = root.join("templates");
  let keep = templates.join("keep.txt");
  let page = templates.join("page.html");
  fs::create_dir(&templates).expect("create templates");
  write_with_mtime(&keep, "keep", aged);
  write_with_mtime(&page, "page", aged);
  set_dir_modified(&templates, aged);

  tokio::time::sleep(Duration::from_millis(40)).await;
  let start = SystemTime::now();
  let start_ms = system_time_to_millis(start);
  tokio::time::sleep(Duration::from_millis(40)).await;

  fs::remove_file(&page).expect("remove page.html");

  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let templates_p = intern(&templates);
  let delta = harness
    .update(
      (vec![], vec![]),
      (vec![templates_p.clone()], vec![]),
      (vec![], vec![]),
      start,
    )
    .await
    .expect("register templates context");
  let events = harness
    .scan_directory_tree(delta.dirs_to_scan, true, None)
    .await;
  assert!(
    events
      .iter()
      .any(|(path, kind)| path == &templates_p && *kind == FsEventKind::Change),
    "initial context scan deletion must emit Change: {events:?}"
  );

  let (_, dirs) = harness.collect_time_info_entries();
  let safe_time = context_safe_time(&dirs, &templates);
  assert!(
    safe_time >= start_ms,
    "context safe_time ({safe_time}) must advance past start ({start_ms})"
  );
}

#[tokio::test]
async fn promoting_file_only_directory_advances_context_safe_time() {
  let aged = SystemTime::now() - Duration::from_secs(60);
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp.path().canonicalize().expect("canonicalize tempdir");
  let templates = root.join("templates");
  let keep = templates.join("keep.txt");
  fs::create_dir(&templates).expect("create templates");
  write_with_mtime(&keep, "keep", aged);
  set_dir_modified(&templates, aged);

  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let templates_p = intern(&templates);
  let keep_p = intern(&keep);
  let initial = harness
    .update(
      (vec![keep_p], vec![]),
      (vec![], vec![]),
      (vec![], vec![]),
      aged,
    )
    .await
    .expect("register keep.txt");
  let _ = harness
    .scan_directory_tree(initial.dirs_to_scan, true, None)
    .await;

  tokio::time::sleep(Duration::from_millis(40)).await;
  let round2_start = SystemTime::now();
  let round2_start_ms = system_time_to_millis(round2_start);
  tokio::time::sleep(Duration::from_millis(40)).await;
  set_dir_modified(&templates, SystemTime::now());

  harness.reset();
  let attach = harness
    .update(
      (vec![], vec![]),
      (vec![templates_p.clone()], vec![]),
      (vec![], vec![]),
      round2_start,
    )
    .await
    .expect("promote templates to context");
  assert!(
    attach
      .attach_events
      .iter()
      .any(|(path, kind)| path == &templates_p && *kind == FsEventKind::Change),
    "promoting file-only directory must emit Change: {:?}",
    attach.attach_events
  );

  let (_, dirs) = harness.collect_time_info_entries();
  let safe_time = context_safe_time(&dirs, &templates);
  assert!(
    safe_time >= round2_start_ms,
    "promoted context safe_time ({safe_time}) must advance past round2_start ({round2_start_ms})"
  );
}

#[tokio::test]
async fn initial_context_scan_new_empty_subdir_advances_context_safe_time() {
  let aged = SystemTime::now() - Duration::from_secs(60);
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp.path().canonicalize().expect("canonicalize tempdir");
  let templates = root.join("templates");
  let keep = templates.join("keep.txt");
  let sub = templates.join("sub");
  fs::create_dir(&templates).expect("create templates");
  write_with_mtime(&keep, "keep", aged);
  set_dir_modified(&templates, aged);

  tokio::time::sleep(Duration::from_millis(40)).await;
  let start = SystemTime::now();
  let start_ms = system_time_to_millis(start);
  tokio::time::sleep(Duration::from_millis(40)).await;

  fs::create_dir(&sub).expect("create empty subdir");
  set_dir_modified(&templates, aged);

  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let templates_p = intern(&templates);
  let sub_p = intern(&sub);
  let delta = harness
    .update(
      (vec![], vec![]),
      (vec![templates_p.clone()], vec![]),
      (vec![], vec![]),
      start,
    )
    .await
    .expect("register templates context");
  let events = harness
    .scan_directory_tree(delta.dirs_to_scan, true, None)
    .await;
  assert!(
    events
      .iter()
      .any(|(path, kind)| path == &sub_p && *kind == FsEventKind::Change),
    "new empty subdir during initial scan must emit Change: {events:?}"
  );

  let (_, dirs) = harness.collect_time_info_entries();
  let safe_time = context_safe_time(&dirs, &templates);
  assert!(
    safe_time >= start_ms,
    "parent context safe_time ({safe_time}) must reflect new empty subdir past start ({start_ms})"
  );
}

#[tokio::test]
async fn nested_context_scan_deletion_advances_root_safe_time() {
  let aged = SystemTime::now() - Duration::from_secs(60);
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp.path().canonicalize().expect("canonicalize tempdir");
  let templates = root.join("templates");
  let sub = templates.join("sub");
  let keep = templates.join("keep.txt");
  let page = sub.join("page.html");
  fs::create_dir_all(&sub).expect("create templates/sub");
  write_with_mtime(&keep, "keep", aged);
  write_with_mtime(&page, "page", aged);
  set_dir_modified(&sub, aged);
  set_dir_modified(&templates, aged);

  tokio::time::sleep(Duration::from_millis(40)).await;
  let start = SystemTime::now();
  tokio::time::sleep(Duration::from_millis(40)).await;
  fs::write(&keep, "updated").expect("update keep.txt");

  tokio::time::sleep(Duration::from_millis(80)).await;
  let read_at = SystemTime::now();
  let read_at_ms = system_time_to_millis(read_at);
  tokio::time::sleep(Duration::from_millis(40)).await;

  fs::remove_file(&page).expect("remove templates/sub/page.html");

  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let templates_p = intern(&templates);
  let sub_p = intern(&sub);
  let delta = harness
    .update(
      (vec![], vec![]),
      (vec![templates_p.clone()], vec![]),
      (vec![], vec![]),
      start,
    )
    .await
    .expect("register templates context");
  let events = harness
    .scan_directory_tree(delta.dirs_to_scan, true, None)
    .await;
  assert!(
    events
      .iter()
      .any(|(path, kind)| path == &sub_p && *kind == FsEventKind::Change),
    "nested subdir deletion during initial scan must emit Change: {events:?}"
  );

  let (_, dirs) = harness.collect_time_info_entries();
  let safe_time = context_safe_time(&dirs, &templates);
  assert!(
    safe_time >= read_at_ms,
    "root context safe_time ({safe_time}) must advance past read_at ({read_at_ms})"
  );
}

#[tokio::test]
async fn warm_nested_subdir_attach_deletion_advances_root_safe_time() {
  let aged = SystemTime::now() - Duration::from_secs(60);
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp.path().canonicalize().expect("canonicalize tempdir");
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
  let keep_p = intern(&keep);
  let initial = harness
    .update(
      (vec![keep_p], vec![]),
      (vec![], vec![]),
      (vec![], vec![]),
      aged,
    )
    .await
    .expect("register templates/sub/keep.txt");
  let _ = harness
    .scan_directory_tree(initial.dirs_to_scan, true, None)
    .await;

  tokio::time::sleep(Duration::from_millis(40)).await;
  let round2_start = SystemTime::now();
  let round2_start_ms = system_time_to_millis(round2_start);
  tokio::time::sleep(Duration::from_millis(40)).await;

  fs::remove_file(&page).expect("remove templates/sub/page.html");

  harness.reset();
  let delta = harness
    .update(
      (vec![], vec![]),
      (vec![templates_p.clone()], vec![]),
      (vec![], vec![]),
      round2_start,
    )
    .await
    .expect("register templates context");
  let mut events = delta.attach_events;
  events.extend(
    harness
      .scan_directory_tree(delta.dirs_to_scan, true, None)
      .await,
  );
  assert!(
    events
      .iter()
      .any(|(path, kind)| path == &sub_p && *kind == FsEventKind::Change),
    "warm nested subdir deletion must emit Change: {events:?}"
  );

  let (_, dirs) = harness.collect_time_info_entries();
  let safe_time = context_safe_time(&dirs, &templates);
  assert!(
    safe_time >= round2_start_ms,
    "root context safe_time ({safe_time}) must advance past round2_start ({round2_start_ms})"
  );
}

#[tokio::test]
async fn nested_context_deletion_after_parent_discovery_advances_root_safe_time() {
  let aged = SystemTime::now() - Duration::from_secs(60);
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp.path().canonicalize().expect("canonicalize tempdir");
  let templates = root.join("templates");
  let sub = templates.join("sub");
  let keep = templates.join("keep.txt");
  let page = sub.join("page.html");
  fs::create_dir_all(&sub).expect("create templates/sub");
  write_with_mtime(&keep, "keep", aged);
  write_with_mtime(&page, "page", aged);
  set_dir_modified(&sub, aged);
  set_dir_modified(&templates, aged);

  tokio::time::sleep(Duration::from_millis(40)).await;
  let start = SystemTime::now();
  tokio::time::sleep(Duration::from_millis(40)).await;
  fs::write(&keep, "updated").expect("update keep.txt");

  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let templates_p = intern(&templates);
  let sub_p = intern(&sub);
  let _ = harness
    .update(
      (vec![], vec![]),
      (vec![templates_p], vec![]),
      (vec![], vec![]),
      start,
    )
    .await
    .expect("register templates context");

  let (_, discovered_children) = harness.scan_directory(&intern(&templates), true).await;
  assert_eq!(discovered_children, vec![sub_p.clone()]);

  tokio::time::sleep(Duration::from_millis(80)).await;
  let read_at = SystemTime::now();
  let read_at_ms = system_time_to_millis(read_at);
  tokio::time::sleep(Duration::from_millis(40)).await;

  fs::remove_file(&page).expect("remove templates/sub/page.html before child scan");

  let (child_events, _) = harness.scan_directory(&sub_p, true).await;
  assert!(
    child_events
      .iter()
      .any(|(path, kind)| path == &sub_p && *kind == FsEventKind::Change),
    "child initial scan after post-discovery deletion must emit Change: {child_events:?}"
  );

  let (_, dirs) = harness.collect_time_info_entries();
  let safe_time = context_safe_time(&dirs, &templates);
  assert!(
    safe_time >= read_at_ms,
    "root context safe_time ({safe_time}) must advance past read_at ({read_at_ms})"
  );
}
