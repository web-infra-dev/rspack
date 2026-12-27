use std::{
  collections::HashSet,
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

/// Runs `analyzer.scan` with a start time earlier than `file_mtime` and waits
/// until every expected file has emitted its scan-generated event, guaranteeing
/// all directory snapshots are committed before removals are injected.
async fn scan_and_wait(
  analyzer: &mut DirectoryAnalyzer,
  file_mtime: SystemTime,
  expected_files: &[&Path],
) {
  let start_time = file_mtime - Duration::from_secs(10);
  analyzer.scan(start_time);
  let mut pending: HashSet<InternedPath> = expected_files.iter().map(intern).collect();
  while !pending.is_empty() {
    let batch = tokio::time::timeout(Duration::from_secs(5), analyzer.next_events())
      .await
      .unwrap_or_else(|_| panic!("timed out waiting for initial scan of {pending:?}"));
    for (path, _) in batch {
      pending.remove(&path);
    }
  }
}

#[tokio::test]
async fn directory_watched_as_an_entry_and_through_its_parent_reports_removal_once() {
  let temp = tempfile::tempdir().expect("create tempdir");
  let src = temp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let config = src.join("config");
  let marker = src.join("marker.js");
  fs::create_dir(&config).expect("create config");

  let mut analyzer = DirectoryAnalyzer::default();
  analyzer
    .register_and_scan_context(intern(&src), SystemTime::now())
    .await
    .expect("scan parent directory");
  analyzer
    .update(
      (vec![intern(&config)], vec![]),
      Default::default(),
      Default::default(),
    )
    .await
    .expect("watch config as an entry");

  fs::remove_dir(&config).expect("remove config");
  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(config.as_std_path().to_path_buf()),
  );
  // The analyzer processes the marker after the parent's stat of config completes.
  fs::write(&marker, "").expect("create marker");
  analyzer.on_native_event(
    Event::new(EventKind::Create(CreateKind::File)).add_path(marker.as_std_path().to_path_buf()),
  );

  let removal = tokio::time::timeout(Duration::from_secs(2), analyzer.next_event_batch())
    .await
    .expect("receive directory removal");
  assert_eq!(removal.raw, vec![(intern(&config), FsEventKind::Remove)]);
  assert_eq!(removal.context_removal, Some(intern(&config)));

  let next = tokio::time::timeout(Duration::from_secs(2), analyzer.next_event_batch())
    .await
    .expect("receive marker");
  assert_eq!(next.raw, vec![(intern(&marker), FsEventKind::Create)]);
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
  scan_and_wait(&mut analyzer, aged, &[&entry]).await;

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
  scan_and_wait(&mut analyzer, aged, &[&index]).await;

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
  scan_and_wait(&mut analyzer, aged, &[&file_a, &file_b, &ping]).await;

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
  scan_and_wait(&mut analyzer, aged, &[&file_a, &ping]).await;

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

#[tokio::test]
async fn repeated_child_removals_in_removed_tree_report_once_and_reset_on_reappear() {
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let tree = root.join("src/tree");
  let ping = root.join("control/ping.js");
  let aged = UNIX_EPOCH + Duration::from_secs(1_600_000_000);

  let files: Vec<_> = (0..64).map(|i| tree.join(format!("d{i}/f.js"))).collect();
  for file in &files {
    write_with_mtime(file, "export default 1;\n", aged);
  }
  write_with_mtime(&ping, "export const ping = 1;\n", aged);

  let mut registered: Vec<InternedPath> = files.iter().map(intern).collect();
  registered.push(intern(&ping));

  let mut analyzer = DirectoryAnalyzer::default();
  analyzer
    .update((registered, vec![]), (vec![], vec![]), (vec![], vec![]))
    .await
    .expect("register tree files");
  let expected_refs: Vec<&Path> = files
    .iter()
    .map(|p| p.as_path())
    .chain(std::iter::once(ping.as_path()))
    .collect();
  scan_and_wait(&mut analyzer, aged, &expected_refs).await;

  fs::remove_dir_all(&tree).expect("remove src/tree");
  for file in &files {
    analyzer.on_native_event(
      Event::new(EventKind::Remove(RemoveKind::File)).add_path(file.as_std_path().to_path_buf()),
    );
  }
  fs::write(&ping, "export const ping = 2;\n").expect("update ping");
  analyzer.on_native_event(
    Event::new(EventKind::Create(CreateKind::File)).add_path(ping.as_std_path().to_path_buf()),
  );

  // The first child removal sweeps the missing tree once and emits every file once;
  // all remaining 63 child removals are suppressed and skip re-sweeping the subtree.
  let first = tokio::time::timeout(Duration::from_secs(2), analyzer.next_event_batch())
    .await
    .expect("receive swept tree batch");
  let expected_set: HashSet<InternedPath> = files.iter().map(intern).collect();
  let reported_set: HashSet<InternedPath> = first
    .dependencies
    .iter()
    .filter(|(_, kind)| *kind == FsEventKind::Remove)
    .map(|(path, _)| path.clone())
    .collect();
  assert_eq!(reported_set, expected_set);
  assert_eq!(first.raw.len(), files.len());

  let barrier = tokio::time::timeout(Duration::from_secs(2), analyzer.next_event_batch())
    .await
    .expect("receive barrier batch");
  assert_eq!(
    barrier.dependencies,
    vec![(intern(&ping), FsEventKind::Create)],
    "subsequent child removals must not emit duplicates"
  );

  // Recreate one descendant file, then remove the whole tree again to confirm
  // the swept-subtree state cleared on reappearance.
  let sample = &files[0];
  write_with_mtime(sample, "export default 2;\n", aged);
  analyzer.on_native_event(
    Event::new(EventKind::Create(CreateKind::File)).add_path(sample.as_std_path().to_path_buf()),
  );
  let recreated = tokio::time::timeout(Duration::from_secs(2), analyzer.next_events())
    .await
    .expect("receive recreated sample");
  assert_eq!(recreated, vec![(intern(sample), FsEventKind::Create)]);

  fs::remove_dir_all(&tree).expect("remove src/tree second time");
  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(tree.as_std_path().to_path_buf()),
  );
  let removed_again = tokio::time::timeout(Duration::from_secs(2), analyzer.next_events())
    .await
    .expect("receive second tree removal");
  assert_eq!(removed_again, vec![(intern(sample), FsEventKind::Remove)]);
}

#[tokio::test]
async fn initial_missing_scan_clearing_missing_ancestor_reports_existing_sibling_file() {
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let dir = root.join("src/dir");
  let existing = dir.join("sub1/existing.js");
  let new_missing = dir.join("sub2/new_file.js");
  let aged = UNIX_EPOCH + Duration::from_secs(1_600_000_000);

  write_with_mtime(&existing, "export default 1;\n", aged);

  let mut analyzer = DirectoryAnalyzer::default();
  analyzer
    .update(
      (vec![intern(&existing)], vec![]),
      (vec![], vec![]),
      (vec![], vec![]),
    )
    .await
    .expect("register existing file");
  scan_and_wait(&mut analyzer, aged, &[&existing]).await;

  // Remove the shared ancestor before any native removal event is delivered,
  // then register and scan a new missing file under a sibling subdirectory.
  fs::remove_dir_all(&dir).expect("remove src/dir");
  analyzer
    .update(
      (vec![intern(&new_missing)], vec![]),
      (vec![], vec![]),
      (vec![], vec![]),
    )
    .await
    .expect("register new missing sibling file");
  analyzer.scan(SystemTime::now());

  let batch = tokio::time::timeout(Duration::from_secs(2), analyzer.next_events())
    .await
    .expect("receive initial_missing scan removal batch");
  assert!(
    batch.contains(&(intern(&new_missing), FsEventKind::Remove)),
    "expected initial_missing removal for new_file.js, got {batch:?}"
  );
  assert!(
    batch.contains(&(intern(&existing), FsEventKind::Remove)),
    "expected previously present sibling existing.js removal before ancestor sweep clears snapshot, got {batch:?}"
  );
}

#[tokio::test]
async fn stale_metadata_before_directory_removal_does_not_report_a_change() {
  use notify::event::{MetadataKind, ModifyKind};

  let temp = tempfile::tempdir().expect("create tempdir");
  let parent = temp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let child = parent.join("child");
  fs::create_dir(&child).expect("create child");
  let mut analyzer = DirectoryAnalyzer::default();
  analyzer
    .register_and_scan_context(intern(&parent), SystemTime::now())
    .await
    .expect("scan parent");
  analyzer
    .update(
      (vec![intern(&child)], vec![]),
      Default::default(),
      Default::default(),
    )
    .await
    .expect("watch child as an entry");

  fs::remove_dir(&child).expect("remove child");
  for kind in [
    EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)),
    EventKind::Remove(RemoveKind::Folder),
  ] {
    analyzer.on_native_event(Event::new(kind).add_path(child.as_std_path().to_path_buf()));
  }

  let batch = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
    .await
    .expect("receive directory removal");
  assert_eq!(batch.raw, vec![(intern(&child), FsEventKind::Remove)]);
  assert_eq!(batch.context_removal, Some(intern(&child)));
}

#[tokio::test]
async fn a_late_file_removal_does_not_remove_its_replacement_directory() {
  use FsEventKind::{Change, Create, Remove};

  let temp = tempfile::tempdir().expect("create tempdir");
  let parent = temp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let target = parent.join("target");
  let marker = parent.join("marker");
  let mut analyzer = DirectoryAnalyzer::default();
  analyzer
    .update(
      (vec![intern(&marker)], vec![]),
      Default::default(),
      (vec![intern(&target)], vec![]),
    )
    .await
    .expect("watch missing target");
  analyzer.scan(SystemTime::now() + Duration::from_secs(60));
  analyzer
    .update(Default::default(), Default::default(), Default::default())
    .await
    .expect("finish initial scan");

  let notify = |path: &Path, kind| Event::new(kind).add_path(path.as_std_path().to_owned());
  fs::write(&target, "old").expect("create file");
  analyzer.on_native_event(notify(&target, EventKind::Create(CreateKind::File)));
  let created = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
    .await
    .expect("observe file");
  assert_eq!(created.raw, [(intern(&target), Create)]);

  fs::remove_file(&target).expect("remove file");
  fs::create_dir(&target).expect("replace file with directory");
  analyzer.on_native_event(notify(&target, EventKind::Create(CreateKind::Any)));
  analyzer.on_native_event(notify(&target, EventKind::Remove(RemoveKind::File)));
  fs::write(&marker, "").expect("create marker");
  analyzer.on_native_event(notify(&marker, EventKind::Create(CreateKind::File)));

  let mut raw = Vec::new();
  loop {
    let batch = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
      .await
      .expect("observe replacement or marker");
    if batch.raw == [(intern(&marker), Create)] {
      break;
    }
    for (path, kind) in batch.raw {
      assert_eq!(path, intern(&target));
      raw.push(if kind == Create { Change } else { kind });
    }
  }
  raw.dedup();
  assert_eq!(raw, [Remove, Change]);
}
