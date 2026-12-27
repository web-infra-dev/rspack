use std::{
  fs,
  time::{Duration, SystemTime},
};

use notify::{
  Event, EventKind,
  event::{CreateKind, RemoveKind},
};
use rspack_paths::{AssertUtf8, InternedPath};
use rspack_watcher::{
  FsEventKind::{Change, Create, Remove},
  testing::DirectoryAnalyzer,
};
use tempfile::TempDir;

fn fixture() -> (TempDir, InternedPath, InternedPath) {
  let temp = TempDir::new().expect("create fixture");
  let parent = InternedPath::from(
    temp
      .path()
      .canonicalize()
      .expect("resolve fixture")
      .assert_utf8(),
  );
  let child = InternedPath::from(parent.join("child"));
  (temp, parent, child)
}

fn removal(path: &InternedPath, kind: RemoveKind) -> Event {
  Event::new(EventKind::Remove(kind)).add_path(path.as_std_path().to_owned())
}

async fn assert_removal(
  analyzer: &mut DirectoryAnalyzer,
  path: &InternedPath,
  changed_contexts: &[&InternedPath],
  removed_dependency: bool,
) {
  let marker_file = tempfile::NamedTempFile::new_in(changed_contexts[0]).expect("create marker");
  let marker = InternedPath::from(marker_file.path().assert_utf8());
  analyzer.on_native_event(
    Event::new(EventKind::Create(CreateKind::File)).add_path(marker.as_std_path().to_owned()),
  );

  let mut raw = Vec::new();
  let mut contexts = Vec::new();
  let mut dependencies = Vec::new();
  loop {
    let batch = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
      .await
      .expect("receive removal or marker");
    if batch.raw == [(marker.clone(), Create)] {
      assert_eq!(batch.context_removal, None);
      break;
    }
    raw.extend(batch.raw);
    contexts.extend(batch.context_removal);
    dependencies.extend(batch.dependencies);
  }
  let mut expected: Vec<_> = removed_dependency
    .then(|| (path.clone(), Remove))
    .into_iter()
    .collect();
  assert_eq!(raw, expected);
  assert_eq!(contexts, std::slice::from_ref(path));
  expected.extend(changed_contexts.iter().map(|&dir| (dir.clone(), Change)));
  dependencies.sort_by(|a, b| a.0.cmp(&b.0));
  expected.sort_by(|a, b| a.0.cmp(&b.0));
  assert_eq!(dependencies, expected);
}

#[tokio::test]
async fn removing_nested_context_members_reports_each_path_and_its_affected_dependencies() {
  let empty = || (vec![], vec![]);
  let added = |p: &InternedPath| (vec![p.clone()], vec![]);

  let (_temp, parent, child) = fixture();
  let inside = InternedPath::from(child.join("inside.js"));
  for (files, missing) in [
    (empty(), empty()),
    (added(&inside), empty()),
    (empty(), added(&inside)),
    (added(&child), empty()),
    (empty(), added(&child)),
  ] {
    let is_dependency = |path| files.0.contains(path) || missing.0.contains(path);
    let inside_dependency = is_dependency(&inside);
    fs::create_dir(&child).expect("create nested context");
    fs::write(&inside, "").expect("populate nested context");

    let mut analyzer = DirectoryAnalyzer::default();
    analyzer
      .update(
        files,
        (vec![parent.clone(), child.clone()], vec![]),
        missing,
      )
      .await
      .expect("subscribe to nested contexts");

    fs::remove_file(&inside).expect("remove nested file");
    analyzer.on_native_event(removal(&inside, RemoveKind::File));
    assert_removal(
      &mut analyzer,
      &inside,
      &[&parent, &child],
      inside_dependency,
    )
    .await;

    fs::remove_dir(&child).expect("remove empty context");
    analyzer.on_native_event(removal(&child, RemoveKind::Folder));
    assert_removal(&mut analyzer, &child, &[&parent], true).await;
  }
}

async fn watch_overlapping_contexts(
  parent: &InternedPath,
  child: &InternedPath,
) -> DirectoryAnalyzer {
  let analyzer = DirectoryAnalyzer::default();
  analyzer
    .update(
      Default::default(),
      (vec![parent.clone(), child.clone()], vec![]),
      (vec![child.clone()], vec![]),
    )
    .await
    .expect("watch contexts and missing entry");
  analyzer.scan(SystemTime::now() + Duration::from_secs(60));
  analyzer
    .update(Default::default(), Default::default(), Default::default())
    .await
    .expect("finish initial scan");
  analyzer
}

#[tokio::test]
async fn polling_overlapping_subscriptions_reports_each_removal_once() {
  let (_temp, parent, child) = fixture();
  for order in [[&parent, &child], [&child, &parent]] {
    fs::create_dir(&child).expect("create child");
    let mut analyzer = watch_overlapping_contexts(&parent, &child).await;
    fs::remove_dir(&child).expect("remove child");
    for path in order {
      analyzer.poll_directory(path).await;
    }
    assert_removal(&mut analyzer, &child, &[&parent], true).await;
  }
}

#[tokio::test]
async fn the_parent_reports_each_gap_even_if_the_child_misses_it() {
  let (_temp, parent, child) = fixture();
  fs::create_dir(&child).expect("create child");
  let mut analyzer = watch_overlapping_contexts(&parent, &child).await;
  for _ in 0..2 {
    fs::remove_dir(&child).expect("remove child");
    analyzer.poll_directory(&parent).await;
    fs::create_dir(&child).expect("recreate before child poll");
    assert_removal(&mut analyzer, &child, &[&parent], true).await;
    analyzer.poll_directory(&parent).await;
    let added = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
      .await
      .expect("parent observes recreation");
    assert!(added.dependencies.contains(&(child.clone(), Create)));
  }
}

#[cfg(unix)]
#[tokio::test]
async fn an_unreadable_child_notifies_the_parent_of_lost_entries() {
  use std::os::unix::fs::PermissionsExt;

  let (_temp, parent, child) = fixture();
  let file = InternedPath::from(child.join("file.js"));
  fs::create_dir(&child).expect("create child");
  fs::write(&file, "").expect("create file");
  let mut analyzer = DirectoryAnalyzer::default();
  analyzer
    .register_and_scan_context(parent.clone(), SystemTime::now())
    .await
    .expect("watch parent");
  let original = fs::metadata(&child).expect("stat child").permissions();
  fs::set_permissions(&child, fs::Permissions::from_mode(0o111)).expect("deny listing");
  let denied = fs::read_dir(&child).is_err();
  if denied {
    analyzer.poll_directory(&child).await;
  }
  fs::set_permissions(&child, original).expect("restore access");
  if denied {
    assert_removal(&mut analyzer, &file, &[&parent], false).await;
  }
}

#[cfg(unix)]
#[tokio::test]
async fn recreating_a_removed_unreadable_directory_reports_creation() {
  use std::os::unix::fs::PermissionsExt;

  let (_temp, parent, child) = fixture();
  fs::create_dir(&child).expect("create child");
  let mut analyzer = DirectoryAnalyzer::default();
  analyzer
    .register_and_scan_context(child.clone(), SystemTime::now())
    .await
    .expect("watch child");

  fs::set_permissions(&child, fs::Permissions::from_mode(0o111)).expect("deny listing");
  if fs::read_dir(&child).is_ok() {
    return;
  }
  analyzer.poll_directory(&child).await;
  let removed = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
    .await
    .expect("report loss of access");
  assert_eq!(removed.raw, [(child.clone(), Remove)]);

  fs::remove_dir(&child).expect("remove unreadable directory");
  analyzer.poll_directory(&parent).await;
  fs::create_dir(&child).expect("recreate directory");
  analyzer.poll_directory(&parent).await;
  let recreated = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
    .await
    .expect("report recreation");
  assert_eq!(recreated.raw, [(child, Create)]);
}
