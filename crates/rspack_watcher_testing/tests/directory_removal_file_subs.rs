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
async fn file_replacing_an_unwatched_ancestor_removes_nested_file_subscribers() {
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let tree = root.join("tree");
  let file = tree.join("nested/file.js");
  let control = root.join("control/ping.js");
  let aged = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  write_with_mtime(&file, "before", aged);
  write_with_mtime(&control, "before", aged);
  let mut analyzer = DirectoryAnalyzer::default();
  analyzer
    .update(
      (vec![intern(&file), intern(&control)], vec![]),
      Default::default(),
      Default::default(),
    )
    .await
    .expect("watch files");
  scan_and_wait(&mut analyzer, aged, &[&file, &control]).await;

  fs::remove_dir_all(&tree).expect("remove tree");
  fs::write(&tree, "replacement").expect("replace tree");
  analyzer.on_native_event(
    Event::new(EventKind::Create(CreateKind::File)).add_path(tree.into_std_path_buf()),
  );
  let batch = tokio::time::timeout(Duration::from_secs(2), analyzer.next_event_batch())
    .await
    .expect("receive replacement");
  assert_eq!(batch.dependencies, [(intern(&file), FsEventKind::Remove)]);
  assert_eq!(batch.raw, batch.dependencies);
  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::File)).add_path(file.as_std_path().to_owned()),
  );
  fs::write(&control, "after").expect("change control");
  analyzer.on_native_event(
    Event::new(EventKind::Create(CreateKind::File)).add_path(control.as_std_path().to_owned()),
  );

  let next = tokio::time::timeout(Duration::from_secs(2), analyzer.next_events())
    .await
    .expect("receive control");
  assert_eq!(next, [(intern(&control), FsEventKind::Create)]);
}

#[tokio::test]
async fn rescan_reports_removed_and_replaced_subtrees_and_preserves_unrelated_times() {
  use rspack_watcher::{FsWatcherIgnored, TimeInfoEntry, testing::ScanHarness};
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let removed = root.join("removed");
  let replaced = root.join("replaced");
  let files = [removed.join("a/f.js"), replaced.join("b/f.js")];
  let other = root.join("other/keep.js");
  let aged = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  for file in files.iter().chain([&other]) {
    write_with_mtime(file, "initial", aged);
  }
  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let delta = harness
    .update(
      (files.iter().chain([&other]).map(intern).collect(), vec![]),
      (vec![intern(&root)], vec![]),
      Default::default(),
      aged,
    )
    .await
    .expect("watch root and files");
  harness
    .scan_directory_tree(delta.dirs_to_scan, true, None)
    .await;

  fs::remove_dir_all(&removed).expect("remove directory");
  fs::remove_dir_all(&replaced).expect("remove directory to replace");
  fs::write(&replaced, "replacement").expect("replace with file");
  let (events, _) = harness.scan_directory(&intern(&root), false).await;
  let (times, _) = harness.collect_time_info_entries();
  for file in &files {
    assert_eq!(
      events
        .iter()
        .filter(|(p, k)| p == &intern(file) && *k == FsEventKind::Remove)
        .count(),
      1,
      "{events:?}"
    );
    assert!(times.contains(&(file.to_string(), TimeInfoEntry::Null)));
  }
  assert!(times.iter().any(|(p, t)| p == other.as_str()
    && matches!(
      t,
      TimeInfoEntry::Entry {
        timestamp: 1_600_000_000_000,
        ..
      }
    )));
  assert!(
    times
      .iter()
      .any(|(p, t)| p == replaced.as_str() && matches!(t, TimeInfoEntry::Entry { .. }))
  );
}

#[tokio::test]
async fn concurrent_rescans_restore_deleted_subtrees_for_the_next_removal() {
  use rspack_watcher::{FsWatcherIgnored, testing::ScanHarness};
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let tree = root.join("tree");
  let files = [tree.join("direct.js"), tree.join("a/b/nested.js")];
  let aged = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  for file in &files {
    write_with_mtime(file, "initial", aged);
  }
  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let delta = harness
    .update(
      (files.iter().map(intern).collect(), vec![]),
      Default::default(),
      Default::default(),
      aged,
    )
    .await
    .expect("watch files");
  harness
    .scan_directory_tree(delta.dirs_to_scan, true, None)
    .await;
  let dir = intern(&tree);
  for round in 0..2 {
    if round == 1 {
      for file in &files {
        write_with_mtime(file, "recreated", aged);
      }
      let nested = intern(tree.join("a/b"));
      tokio::join!(
        harness.scan_directory(&dir, false),
        harness.scan_directory(&nested, false)
      );
    }
    fs::remove_dir_all(&tree).expect("remove tree");
    let (events, _) = harness.scan_directory(&dir, false).await;
    for file in &files {
      assert!(
        events.contains(&(intern(file), FsEventKind::Remove)),
        "round {round}: {events:?}"
      );
    }
    assert!(harness.scan_directory(&dir, false).await.0.is_empty());
  }
}

#[tokio::test]
async fn unreadable_initial_rescan_reports_observed_file_only_once() {
  use rspack_watcher::{FsWatcherIgnored, testing::ScanHarness};
  let temp = tempfile::tempdir().expect("create tempdir");
  let dir = temp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8()
    .join("src");
  let file = dir.join("entry.js");
  let aged = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  write_with_mtime(&file, "initial", aged);
  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let delta = harness
    .update(
      (vec![intern(&file)], vec![]),
      Default::default(),
      Default::default(),
      aged,
    )
    .await
    .expect("watch file");
  harness
    .scan_directory_tree(delta.dirs_to_scan, true, None)
    .await;

  fs::remove_dir_all(&dir).expect("remove directory");
  let (events, _) = harness.scan_directory(&intern(&dir), true).await;
  assert_eq!(events, [(intern(file), FsEventKind::Remove)]);
}

#[tokio::test]
async fn pruning_a_deleted_context_preserves_removals_for_retained_files() {
  use rspack_watcher::{FsWatcherIgnored, testing::ScanHarness};
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let dir = root.join("src");
  let file = dir.join("entry.js");
  let aged = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  write_with_mtime(&file, "initial", aged);
  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let delta = harness
    .update(
      (vec![intern(&file)], vec![]),
      (vec![intern(&root), intern(&dir)], vec![]),
      Default::default(),
      aged,
    )
    .await
    .expect("watch file and contexts");
  harness
    .scan_directory_tree(delta.dirs_to_scan, true, None)
    .await;

  fs::remove_dir_all(&dir).expect("remove directory");
  harness.reset();
  let delta = harness
    .update(
      Default::default(),
      (vec![], vec![intern(dir)]),
      Default::default(),
      aged,
    )
    .await
    .expect("unwatch inner context");
  assert_eq!(delta.attach_events, [(intern(file), FsEventKind::Remove)]);
}

#[tokio::test]
async fn clearing_a_sparse_subtree_keeps_its_sibling_indexed() {
  use rspack_watcher::{FsWatcherIgnored, testing::ScanHarness};
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let tree = root.join("pkg");
  let sibling = root.join("pkg-other");
  let file = tree.join("a/b/c/file.js");
  let keep = sibling.join("keep.js");
  let aged = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  for path in [&file, &keep] {
    write_with_mtime(path, "initial", aged);
  }
  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let delta = harness
    .update(
      (vec![intern(&file), intern(&keep)], vec![]),
      (vec![intern(&root)], vec![]),
      Default::default(),
      aged,
    )
    .await
    .expect("watch root and files");
  harness
    .scan_directory_tree(delta.dirs_to_scan, true, None)
    .await;
  assert!(harness.has_live_subtree(&intern(&tree)));
  fs::remove_dir_all(&tree).expect("remove subtree");
  harness.scan_directory(&intern(&root), false).await;
  assert!(!harness.has_live_subtree(&intern(&tree)));
  assert!(harness.has_live_subtree(&intern(&sibling)));

  write_with_mtime(&file, "recreated", aged);
  harness
    .scan_directory(&intern(tree.join("a/b/c")), false)
    .await;
  assert!(harness.has_live_subtree(&intern(&tree)));
  harness.reset();
  harness
    .update(
      (vec![], vec![intern(&file)]),
      Default::default(),
      Default::default(),
      aged,
    )
    .await
    .expect("unwatch recreated file");
  assert!(!harness.has_live_subtree(&intern(&tree)));
  assert!(harness.has_live_subtree(&intern(&sibling)));
}

#[tokio::test]
async fn parent_rescan_detaches_a_replaced_child_after_its_own_scan_cleared_the_snapshot() {
  use rspack_watcher::{FsWatcherIgnored, testing::ScanHarness};
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let child = root.join("child");
  fs::create_dir(&child).expect("create child");
  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  let delta = harness
    .update(
      Default::default(),
      (vec![intern(&root)], vec![]),
      Default::default(),
      UNIX_EPOCH,
    )
    .await
    .expect("watch root");
  harness
    .scan_directory_tree(delta.dirs_to_scan, true, None)
    .await;
  assert!(harness.directory_state(&intern(&child)).is_some());

  fs::remove_dir(&child).expect("remove child");
  fs::write(&child, "replacement").expect("replace with file");
  harness.scan_directory(&intern(&child), false).await;
  assert!(!harness.has_live_subtree(&intern(&child)));
  harness.scan_directory(&intern(&root), false).await;
  assert!(harness.directory_state(&intern(&child)).is_none());
}
