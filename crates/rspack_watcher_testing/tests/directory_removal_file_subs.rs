use std::{
  fs,
  time::{Duration, SystemTime, UNIX_EPOCH},
};

use notify::{
  Event, EventKind,
  event::{CreateKind, RemoveKind},
};
use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
use rspack_watcher::{FsEventKind, testing::DirectoryAnalyzer};

fn intern(path: impl AsRef<Path>) -> InternedPath {
  InternedPath::from(path.as_ref())
}

fn write_with_mtime(path: &Path, contents: &str, mtime: SystemTime) {
  if let Some(parent) = path.parent() {
    fs::create_dir_all(parent).expect("create parent dir");
  }
  fs::write(path, contents).expect("write file");
  fs::File::options()
    .write(true)
    .open(path)
    .expect("open file")
    .set_modified(mtime)
    .expect("set mtime");
}

#[tokio::test]
async fn coalesced_directory_removal_reports_explicit_file_subscribers_and_marks_absent() {
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let sub = root.join("src/sub");
  let entry = sub.join("entry.js");
  let absent = sub.join("absent.js");
  let aged = UNIX_EPOCH + Duration::from_secs(1_600_000_000);

  write_with_mtime(&entry, "export default 1;\n", aged);

  let mut analyzer = DirectoryAnalyzer::default();
  analyzer
    .update(
      (vec![intern(&entry)], vec![]),
      (vec![], vec![]),
      (vec![intern(&absent)], vec![]),
    )
    .await
    .expect("register file and missing");
  analyzer.scan(SystemTime::now());
  tokio::time::sleep(Duration::from_millis(50)).await;

  fs::remove_dir_all(&sub).expect("remove src/sub");
  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(sub.as_std_path().to_path_buf()),
  );

  let removed = tokio::time::timeout(Duration::from_secs(2), analyzer.next_events())
    .await
    .expect("receive removal batch");
  assert!(
    removed.contains(&(intern(&entry), FsEventKind::Remove)),
    "expected explicit file subscriber removal, got {removed:?}"
  );
  assert!(
    !removed.iter().any(|(path, _)| path == &intern(&absent)),
    "missing-only subscriber must not be reported as removed, got {removed:?}"
  );

  // Recreating the file with the exact same aged mtime must still report
  // because the directory removal recorded `ReportedBaseline::Absent`.
  write_with_mtime(&entry, "export default 1;\n", aged);
  analyzer.on_native_event(
    Event::new(EventKind::Create(CreateKind::File)).add_path(entry.as_std_path().to_path_buf()),
  );
  let recreated = tokio::time::timeout(Duration::from_secs(2), analyzer.next_events())
    .await
    .expect("receive recreation batch");
  assert!(
    recreated.contains(&(intern(&entry), FsEventKind::Create)),
    "expected recreated file notification with preserved aged mtime, got {recreated:?}"
  );
}

#[tokio::test]
async fn removing_ancestor_context_reports_nested_explicit_file_subscribers() {
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let dir_a = root.join("src/a");
  let index = dir_a.join("b/index.js");
  let aged = UNIX_EPOCH + Duration::from_secs(1_600_000_000);

  write_with_mtime(&index, "export default 1;\n", aged);

  let mut analyzer = DirectoryAnalyzer::default();
  analyzer
    .register_and_scan_context(intern(&dir_a), SystemTime::now())
    .await
    .expect("register and scan src/a");
  analyzer
    .update(
      (vec![intern(&index)], vec![]),
      (vec![], vec![]),
      (vec![], vec![]),
    )
    .await
    .expect("register nested explicit file");
  analyzer.scan(SystemTime::now());
  tokio::time::sleep(Duration::from_millis(50)).await;

  fs::remove_dir_all(&dir_a).expect("remove src/a");
  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(dir_a.as_std_path().to_path_buf()),
  );

  let removed = tokio::time::timeout(Duration::from_secs(2), analyzer.next_events())
    .await
    .expect("receive ancestor removal batch");
  assert!(
    removed.contains(&(intern(&dir_a), FsEventKind::Remove)),
    "expected explicit context removal, got {removed:?}"
  );
  assert!(
    removed.contains(&(intern(&index), FsEventKind::Remove)),
    "expected nested explicit file subscriber removal before parent sweep clears snapshot, got {removed:?}"
  );
}

#[tokio::test]
async fn child_removal_before_folder_removal_still_reports_sibling_file() {
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let dir = root.join("src/dir");
  let file_a = dir.join("a.js");
  let file_b = dir.join("b.js");
  let ping = root.join("control/ping.js");
  let aged = UNIX_EPOCH + Duration::from_secs(1_600_000_000);

  write_with_mtime(&file_a, "export const a = 1;\n", aged);
  write_with_mtime(&file_b, "export const b = 1;\n", aged);
  write_with_mtime(&ping, "export const ping = 1;\n", aged);

  let mut analyzer = DirectoryAnalyzer::default();
  analyzer
    .update(
      (
        vec![intern(&file_a), intern(&file_b), intern(&ping)],
        vec![],
      ),
      (vec![], vec![]),
      (vec![], vec![]),
    )
    .await
    .expect("register sibling files");
  analyzer.scan(SystemTime::now());
  tokio::time::sleep(Duration::from_millis(50)).await;

  fs::remove_dir_all(&dir).expect("remove src/dir");
  // Deliver a child file removal before the coalesced folder removal.
  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::File)).add_path(file_a.as_std_path().to_path_buf()),
  );
  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(dir.as_std_path().to_path_buf()),
  );
  fs::write(&ping, "export const ping = 2;\n").expect("update ping");
  analyzer.on_native_event(
    Event::new(EventKind::Create(CreateKind::File)).add_path(ping.as_std_path().to_path_buf()),
  );

  let first = tokio::time::timeout(Duration::from_secs(2), analyzer.next_event_batch())
    .await
    .expect("receive first removal batch");
  assert!(
    first
      .dependencies
      .contains(&(intern(&file_a), FsEventKind::Remove)),
    "expected a.js removal, got {:?}",
    first.dependencies
  );
  assert!(
    first
      .dependencies
      .contains(&(intern(&file_b), FsEventKind::Remove)),
    "expected sibling b.js removal before missing ancestor snapshot is cleared, got {:?}",
    first.dependencies
  );
  assert!(
    first.raw.contains(&(intern(&file_b), FsEventKind::Remove)),
    "expected sibling b.js raw removal, got {:?}",
    first.raw
  );

  // The subsequent folder event must not emit duplicate removals; the next
  // emitted batch should be the control barrier.
  let next = tokio::time::timeout(Duration::from_secs(2), analyzer.next_event_batch())
    .await
    .expect("receive barrier batch");
  assert_eq!(
    next.dependencies,
    vec![(intern(&ping), FsEventKind::Create)],
    "folder removal after child removal must not re-emit sibling removals"
  );
}

#[tokio::test]
async fn folder_removal_before_child_removal_suppresses_duplicate_delete_until_reappear() {
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let dir = root.join("src/dir");
  let file_a = dir.join("a.js");
  let ping = root.join("control/ping.js");
  let aged = UNIX_EPOCH + Duration::from_secs(1_600_000_000);

  write_with_mtime(&file_a, "export const a = 1;\n", aged);
  write_with_mtime(&ping, "export const ping = 1;\n", aged);

  let mut analyzer = DirectoryAnalyzer::default();
  analyzer
    .update(
      (vec![intern(&file_a), intern(&ping)], vec![]),
      (vec![], vec![]),
      (vec![], vec![]),
    )
    .await
    .expect("register file and barrier");
  analyzer.scan(SystemTime::now());
  tokio::time::sleep(Duration::from_millis(50)).await;

  fs::remove_dir_all(&dir).expect("remove src/dir");
  // Deliver folder removal first, followed by the individual child file removal.
  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(dir.as_std_path().to_path_buf()),
  );
  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::File)).add_path(file_a.as_std_path().to_path_buf()),
  );
  fs::write(&ping, "export const ping = 2;\n").expect("update ping");
  analyzer.on_native_event(
    Event::new(EventKind::Create(CreateKind::File)).add_path(ping.as_std_path().to_path_buf()),
  );

  let first = tokio::time::timeout(Duration::from_secs(2), analyzer.next_event_batch())
    .await
    .expect("receive folder removal batch");
  assert_eq!(
    first.raw,
    vec![(intern(&file_a), FsEventKind::Remove)],
    "expected a.js raw removal from folder event"
  );
  assert_eq!(
    first.dependencies,
    vec![(intern(&file_a), FsEventKind::Remove)],
    "expected a.js dependency removal from folder event"
  );

  // The follow-up child removal must be suppressed, so the next batch is the barrier.
  let barrier = tokio::time::timeout(Duration::from_secs(2), analyzer.next_event_batch())
    .await
    .expect("receive barrier batch");
  assert_eq!(
    barrier.raw,
    vec![(intern(&ping), FsEventKind::Create)],
    "follow-up child removal must not emit a duplicate raw delete"
  );

  // Once the file reappears, a subsequent removal must be reported again.
  write_with_mtime(&file_a, "export const a = 2;\n", aged);
  analyzer.on_native_event(
    Event::new(EventKind::Create(CreateKind::File)).add_path(file_a.as_std_path().to_path_buf()),
  );
  let recreated = tokio::time::timeout(Duration::from_secs(2), analyzer.next_events())
    .await
    .expect("receive recreation batch");
  assert_eq!(recreated, vec![(intern(&file_a), FsEventKind::Create)]);

  fs::remove_file(&file_a).expect("remove recreated a.js");
  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::File)).add_path(file_a.as_std_path().to_path_buf()),
  );
  let removed_again = tokio::time::timeout(Duration::from_secs(2), analyzer.next_events())
    .await
    .expect("receive second removal after reappear");
  assert_eq!(removed_again, vec![(intern(&file_a), FsEventKind::Remove)]);
}
