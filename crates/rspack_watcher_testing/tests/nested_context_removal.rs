#[allow(dead_code)]
mod accuracy;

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

#[tokio::test]
async fn a_late_parent_check_does_not_rescan_an_already_removed_entry() {
  let (_temp, parent, child) = fixture();
  fs::create_dir(&child).expect("create child");
  let mut analyzer = watch_overlapping_contexts(&parent, &child).await;
  fs::remove_dir(&child).expect("remove child");
  analyzer.on_native_event(removal(&child, RemoveKind::Folder));
  assert_removal(&mut analyzer, &child, &[&parent], true).await;

  assert!(!analyzer.replay_missing_parent_check(&child));
}

#[tokio::test]
async fn an_ignored_stat_defers_but_does_not_lose_the_parent_check() {
  use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
  };

  use notify::event::{DataChange, ModifyKind};
  use rspack_watcher::FsWatcherIgnored;
  use tokio::sync::Notify;

  let (_temp, parent, child) = fixture();
  fs::create_dir(&child).expect("create child");
  let armed = Arc::new(AtomicBool::new(false));
  let entered = Arc::new(Notify::new());
  let release = Arc::new(Notify::new());
  let ignored = FsWatcherIgnored::Function(Arc::new({
    let armed = Arc::clone(&armed);
    let entered = Arc::clone(&entered);
    let release = Arc::clone(&release);
    let child = child.clone();
    move |path| {
      let hold = path == child.as_str() && armed.swap(false, Ordering::SeqCst);
      let entered = Arc::clone(&entered);
      let release = Arc::clone(&release);
      Box::pin(async move {
        if hold {
          entered.notify_one();
          release.notified().await;
        }
        hold
      })
    }
  }));
  let mut analyzer = DirectoryAnalyzer::with_options(ignored, false);
  for dir in [&parent, &child] {
    analyzer
      .register_and_scan_context(dir.clone(), SystemTime::now())
      .await
      .expect("scan context");
  }

  armed.store(true, Ordering::SeqCst);
  analyzer.on_native_event(
    Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Any)))
      .add_path(child.as_std_path().to_owned()),
  );
  tokio::time::timeout(Duration::from_secs(5), entered.notified())
    .await
    .expect("hold parent stat");
  fs::remove_dir(&child).expect("remove child");
  analyzer.poll_directory(&child).await;
  let removed = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
    .await
    .expect("child removal before parent stat");
  assert_eq!(removed.raw, [(child.clone(), Remove)]);
  assert!(!analyzer.replay_missing_parent_check(&child));

  release.notify_one();
  let changed = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
    .await
    .expect("reconcile the entry missed by the parent");
  assert_eq!(changed.context_removal, Some(child));
  assert_eq!(changed.dependencies, [(parent, Change)]);
}

#[tokio::test]
async fn a_live_directory_replacement_survives_an_unfinished_initial_scan() {
  for duplicate in [false, true] {
    tokio::time::timeout(
      Duration::from_secs(5),
      replace_during_initial_scan(duplicate),
    )
    .await
    .expect("initial scan and live replacement");
  }
}

async fn replace_during_initial_scan(duplicate: bool) {
  use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
  };

  use notify::event::{DataChange, ModifyKind};
  use rspack_watcher::FsWatcherIgnored;
  use tokio::sync::{Notify, Semaphore};

  struct Gates {
    scan_started: Notify,
    release_scan: Semaphore,
    pause_stat: AtomicBool,
    release_stat: Notify,
  }
  let gates = Arc::new(Gates {
    scan_started: Notify::new(),
    release_scan: Semaphore::new(0),
    pause_stat: AtomicBool::new(false),
    release_stat: Notify::new(),
  });
  let (_temp, parent, child) = fixture();
  let gate = InternedPath::from(parent.join("gate"));
  fs::create_dir(&child).expect("create child");
  fs::write(&gate, "").expect("create scan gate");
  let ignored = FsWatcherIgnored::Function(Arc::new({
    let gates = Arc::clone(&gates);
    let child = child.clone();
    let gate = gate.clone();
    move |path| {
      let at_gate = path == gate.as_str();
      let hold = path == child.as_str() && gates.pause_stat.swap(false, Ordering::SeqCst);
      let gates = Arc::clone(&gates);
      Box::pin(async move {
        if at_gate {
          gates.scan_started.notify_one();
          let _permit = gates.release_scan.acquire().await.expect("release scan");
        }
        if hold {
          gates.release_stat.notified().await;
        }
        false
      })
    }
  }));
  let mut analyzer = DirectoryAnalyzer::with_options(ignored, false);
  analyzer
    .update(
      (vec![child.clone()], vec![]),
      (vec![parent.clone()], vec![]),
      Default::default(),
    )
    .await
    .expect("watch parent and child entry");
  analyzer.scan(SystemTime::now() - Duration::from_secs(120));
  gates.scan_started.notified().await;

  // Only the live event can establish the old entry while the scan is blocked.
  let stage = InternedPath::from(parent.join("stage"));
  fs::create_dir(&stage).expect("stage replacement");
  let old = SystemTime::now() - Duration::from_secs(60);
  accuracy::set_modified(&child, old);
  accuracy::set_modified(&stage, old);
  analyzer.on_native_event(
    Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Any)))
      .add_path(child.as_std_path().to_owned()),
  );
  let live = analyzer.next_event_batch().await;
  assert!(
    live.dependencies.contains(&(child.clone(), Create)),
    "{:?}",
    live.dependencies
  );
  let watching_child = |a: &DirectoryAnalyzer| a.analyze().iter().any(|(p, _)| p == &child);
  assert!(watching_child(&analyzer));

  gates.pause_stat.store(true, Ordering::SeqCst);
  fs::remove_dir(&child).expect("remove child");
  analyzer.on_native_event(removal(&child, RemoveKind::Folder));
  while watching_child(&analyzer) {
    tokio::task::yield_now().await;
  }
  if duplicate {
    analyzer.repeat_pending_removal(&child);
  }
  fs::rename(&stage, &child).expect("replace child");
  gates.release_stat.notify_one();

  // The marker follows the queued stats. The gate arrives with the initial scan.
  let marker = InternedPath::from(parent.join("marker"));
  fs::write(&marker, "").expect("write marker");
  analyzer.on_native_event(
    Event::new(EventKind::Create(CreateKind::File)).add_path(marker.as_std_path().to_owned()),
  );
  let mut raw = Vec::new();
  let mut contexts = Vec::new();
  let mut dependencies = Vec::new();
  loop {
    let batch = analyzer.next_event_batch().await;
    if batch.raw == [(marker.clone(), Create)] {
      break;
    }
    raw.extend(batch.raw);
    contexts.extend(batch.context_removal);
    dependencies.extend(batch.dependencies);
  }
  assert_eq!(raw, [(child.clone(), Remove), (child.clone(), Create)]);
  assert_eq!(contexts, std::slice::from_ref(&child));
  assert!(dependencies.contains(&(child.clone(), Create)));
  assert!(dependencies.contains(&(parent, Change)));

  gates.release_scan.add_permits(1);
  loop {
    let batch = analyzer.next_event_batch().await;
    assert!(!batch.raw.iter().any(|(p, _)| p == &child));
    assert_eq!(batch.context_removal, None);
    assert!(!batch.dependencies.iter().any(|(p, _)| p == &child));
    if batch.raw.iter().any(|(p, _)| p == &gate) {
      break;
    }
  }
}

#[cfg(unix)]
#[tokio::test]
async fn removing_a_directory_during_recovery_invalidates_its_watch_and_scan() {
  use std::{os::unix::fs::PermissionsExt, sync::Arc};

  use notify::event::{MetadataKind, ModifyKind};
  use rspack_watcher::{FsWatcherIgnored, TimeInfoEntry};
  use tokio::sync::Notify;

  let (_temp, parent, child) = fixture();
  let file = child.join("old.js");
  fs::create_dir(&child).expect("create child");
  fs::write(&file, "old").expect("create old file");
  fs::set_permissions(&child, fs::Permissions::from_mode(0o111)).expect("deny listing");
  if fs::read_dir(&child).is_ok() {
    fs::set_permissions(&child, fs::Permissions::from_mode(0o755)).expect("restore access");
    return;
  }
  let entered = Arc::new(Notify::new());
  let release = Arc::new(Notify::new());
  let ignored = FsWatcherIgnored::Function(Arc::new({
    let entered = Arc::clone(&entered);
    let release = Arc::clone(&release);
    move |path| {
      let hold = file.as_str() == path;
      let entered = Arc::clone(&entered);
      let release = Arc::clone(&release);
      Box::pin(async move {
        if hold {
          entered.notify_one();
          release.notified().await;
        }
        false
      })
    }
  }));
  let mut analyzer = DirectoryAnalyzer::with_options(ignored, false);
  analyzer
    .register_and_scan_context(child.clone(), SystemTime::now())
    .await
    .expect("watch child");
  let event = |kind| Event::new(kind).add_path(child.as_std_path().to_owned());
  let watching = |a: &DirectoryAnalyzer| a.analyze().iter().any(|(p, _)| p == &child);
  assert!(!watching(&analyzer));
  fs::set_permissions(&child, fs::Permissions::from_mode(0o755)).expect("allow listing");
  analyzer.on_native_event(event(EventKind::Modify(ModifyKind::Metadata(
    MetadataKind::Any,
  ))));
  tokio::time::timeout(Duration::from_secs(5), entered.notified())
    .await
    .expect("pause recovery");
  assert!(watching(&analyzer));

  fs::remove_dir_all(&child).expect("remove child during recovery");
  analyzer.on_native_event(removal(&child, RemoveKind::Folder));
  let removed = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
    .await
    .expect("observe removal before the old scan returns");
  assert_eq!(removed.raw, [(child.clone(), Remove)]);
  assert!(!watching(&analyzer));
  release.notify_one();
  analyzer.poll_directory(&parent).await;
  assert!(!watching(&analyzer));

  fs::create_dir(&child).expect("recreate child");
  let new_file = InternedPath::from(child.join("new.js"));
  fs::write(&new_file, "new").expect("write new file");
  analyzer.poll_directory(&parent).await;
  assert!(watching(&analyzer));
  assert!(
    analyzer.collect_time_info_entries().0.iter().any(
      |(path, entry)| path == new_file.as_str() && matches!(entry, TimeInfoEntry::Entry { .. })
    )
  );
}

#[tokio::test]
async fn a_context_observes_replacement_without_an_entry_subscription() {
  use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
  };

  use rspack_watcher::FsWatcherIgnored;
  use tokio::sync::Notify;

  let (_temp, parent, child) = fixture();
  fs::create_dir(&child).expect("create child");
  let armed = Arc::new(AtomicBool::new(false));
  let release = Arc::new(Notify::new());
  let ignored = FsWatcherIgnored::Function(Arc::new({
    let armed = Arc::clone(&armed);
    let release = Arc::clone(&release);
    let child = child.clone();
    move |path| {
      let hold = path == child.as_str() && armed.swap(false, Ordering::SeqCst);
      let release = Arc::clone(&release);
      Box::pin(async move {
        if hold {
          release.notified().await;
        }
        false
      })
    }
  }));
  let mut analyzer = DirectoryAnalyzer::with_options(ignored, false);
  analyzer
    .register_and_scan_context(parent.clone(), SystemTime::now())
    .await
    .expect("watch parent only");
  armed.store(true, Ordering::SeqCst);
  fs::remove_dir(&child).expect("remove child");
  analyzer.on_native_event(removal(&child, RemoveKind::Folder));
  tokio::time::timeout(Duration::from_secs(5), async {
    while analyzer.analyze().iter().any(|(p, _)| p == &child) {
      tokio::task::yield_now().await;
    }
  })
  .await
  .expect("child saw the removal before the parent stat returned");

  fs::create_dir(&child).expect("replace child");
  release.notify_one();
  let marker = InternedPath::from(parent.join("marker"));
  fs::write(&marker, "").expect("create marker");
  analyzer.on_native_event(
    Event::new(EventKind::Create(CreateKind::File)).add_path(marker.as_std_path().to_owned()),
  );
  let mut removals = Vec::new();
  let mut raw = Vec::new();
  loop {
    let batch = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
      .await
      .expect("receive replacement or marker");
    if batch.raw == [(marker.clone(), Create)] {
      break;
    }
    assert_eq!(batch.dependencies, [(parent.clone(), Change)]);
    if batch.context_removal.is_some() {
      assert!(raw.is_empty(), "removal must precede recreation");
    }
    removals.extend(batch.context_removal);
    raw.extend(batch.raw);
  }
  assert_eq!(removals, std::slice::from_ref(&child));
  assert_eq!(raw, [(child, Create)]);
}
