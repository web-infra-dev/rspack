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
