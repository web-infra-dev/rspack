use std::{
  fs,
  path::{Path, PathBuf},
  sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
  },
  time::{Duration, UNIX_EPOCH},
};

use notify::{
  Event, EventKind, RecursiveMode,
  event::{CreateKind, DataChange, ModifyKind, RenameMode},
};
use rspack_paths::{InternedPath, InternedPathSet};
use rspack_watcher::{
  FsEventKind, FsWatcherIgnored,
  testing::{DirectoryAnalyzer, MockBackend, WatchOp},
};
use tempfile::TempDir;

type Delta = (Vec<InternedPath>, Vec<InternedPath>);

fn fixture() -> (TempDir, PathBuf, InternedPath) {
  let temp = TempDir::new().expect("create fixture");
  let base = temp.path().canonicalize().expect("resolve fixture");
  let base_ip = InternedPath::from(base.clone());
  (temp, base, base_ip)
}

fn empty() -> Delta {
  (vec![], vec![])
}

fn ip(base: &Path, rel: &str) -> InternedPath {
  InternedPath::from(base.join(rel))
}

fn watch_nr(path: InternedPath) -> WatchOp {
  WatchOp::Watch(path, RecursiveMode::NonRecursive)
}

fn active_nr_set(analyzer: &DirectoryAnalyzer) -> InternedPathSet {
  analyzer
    .active_patterns()
    .into_iter()
    .map(|(p, m)| {
      assert_eq!(m, RecursiveMode::NonRecursive);
      p
    })
    .collect()
}

async fn next_events(analyzer: &mut DirectoryAnalyzer) -> Vec<(InternedPath, FsEventKind)> {
  tokio::time::timeout(Duration::from_secs(5), analyzer.next_events())
    .await
    .expect("event processor should report dependency change")
}

async fn wait_for_path(analyzer: &mut DirectoryAnalyzer, target: &InternedPath) {
  let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  loop {
    let remaining = deadline
      .checked_duration_since(tokio::time::Instant::now())
      .expect("timed out waiting for barrier event");
    let events = tokio::time::timeout(remaining, analyzer.next_events())
      .await
      .expect("event processor should deliver barrier event");
    if events.iter().any(|(path, _)| path == target) {
      return;
    }
  }
}

#[tokio::test]
async fn test_same_path_directory_replacement_rebinds_inode_on_event_and_sync() {
  let (_temp, base, _) = fixture();
  let src = ip(&base, "src");
  let sub = ip(&base, "src/generated");
  let entry = ip(&base, "src/generated/entry.js");
  fs::create_dir_all(&sub).expect("mkdir");
  fs::write(&entry, "v1").expect("write");

  let (mut a, mock) = DirectoryAnalyzer::with_mock();
  mock.set_inode(src.clone(), 1, 10);
  mock.set_inode(sub.clone(), 1, 100);

  a.update(
    (vec![entry.clone()], vec![]),
    (vec![src.clone()], vec![]),
    empty(),
  )
  .await
  .expect("update");
  a.sync().expect("sync");
  a.watch_context_subdirs(std::slice::from_ref(&sub))
    .expect("watch subdir");
  let _ = mock.take_ops();

  // Variant A: atomic directory replacement under the same path changes inode -> rebinds on event.
  mock.set_inode(sub.clone(), 1, 200);
  a.on_native_event(
    Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::To)))
      .add_path(sub.as_ref().to_path_buf()),
  );
  let _ = next_events(&mut a).await;
  let ops = mock.take_ops();
  assert_eq!(
    ops,
    vec![WatchOp::Unwatch(sub.clone()), watch_nr(sub.clone())],
    "atomic replacement must unwatch old inode and watch new inode immediately",
  );

  // Variant B: inode changes again and next sync() rebinds invalidated logical watches.
  mock.set_inode(sub.clone(), 1, 300);
  a.invalidate_path(&sub);
  a.update(empty(), empty(), empty()).await.expect("update");
  a.sync().expect("sync");
  let ops = mock.take_ops();
  assert_eq!(
    ops,
    vec![WatchOp::Unwatch(sub.clone()), watch_nr(sub.clone())],
    "sync must rebind invalidated directory whose inode changed",
  );
}

#[tokio::test]
async fn test_ancestor_chain_retained_across_advance_and_rebinds_after_move_recreate() {
  let (_temp, base, _) = fixture();
  let project = ip(&base, "project");
  let generated = ip(&base, "project/generated");
  let deep = ip(&base, "project/generated/modules");
  let missing = ip(&base, "project/generated/modules/entry.js");
  fs::create_dir(&project).expect("mkdir project");

  let (mut a, mock) = DirectoryAnalyzer::with_mock();
  mock.set_inode(project.clone(), 1, 1);

  a.update(empty(), empty(), (vec![missing.clone()], vec![]))
    .await
    .expect("update");
  a.sync().expect("sync");
  assert_eq!(mock.take_ops(), vec![watch_nr(project.clone())]);

  // Create generated/modules and advance anchor chain: project MUST remain watched.
  fs::create_dir_all(&deep).expect("mkdir deep");
  mock.set_inode(generated.clone(), 1, 10);
  mock.set_inode(deep.clone(), 1, 11);
  a.on_native_event(
    Event::new(EventKind::Create(CreateKind::Folder)).add_path(generated.as_ref().to_path_buf()),
  );
  // Wait for async trigger processing by writing a marker file or checking via sync barrier:
  // `generated` is not a registered dependency, so send a Create on an explicit file in `project`
  // or directly sync after trigger handles `generated`.
  let barrier = ip(&base, "project/barrier.js");
  fs::write(&barrier, "1").expect("write barrier");
  a.update((vec![barrier.clone()], vec![]), empty(), empty())
    .await
    .expect("add barrier");
  a.sync().expect("sync barrier");
  let _ = mock.take_ops();

  a.on_native_event(
    Event::new(EventKind::Create(CreateKind::Folder)).add_path(generated.as_ref().to_path_buf()),
  );
  a.on_native_event(
    Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)))
      .add_path(barrier.as_ref().to_path_buf()),
  );
  wait_for_path(&mut a, &barrier).await;

  let active = active_nr_set(&a);
  assert!(
    active.contains(&project) && active.contains(&generated) && active.contains(&deep),
    "ancestor chain must keep project, generated, and modules watched: {active:?}",
  );
  let _ = mock.take_ops();

  // Simulate move+recreate of `generated` with new inodes: `generated` & `deep` rebind while `project` stays intact.
  mock.set_inode(generated.clone(), 1, 20);
  mock.set_inode(deep.clone(), 1, 21);
  a.on_native_event(
    Event::new(EventKind::Create(CreateKind::Folder)).add_path(generated.as_ref().to_path_buf()),
  );
  fs::write(&barrier, "2").expect("write barrier 2");
  a.on_native_event(
    Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)))
      .add_path(barrier.as_ref().to_path_buf()),
  );
  wait_for_path(&mut a, &barrier).await;

  let ops = mock.take_ops();
  assert!(
    ops.contains(&WatchOp::Unwatch(generated.clone()))
      && ops.contains(&watch_nr(generated.clone()))
      && ops.contains(&WatchOp::Unwatch(deep.clone()))
      && ops.contains(&watch_nr(deep.clone())),
    "recreated chain directories must rebind to new inodes: {ops:?}",
  );
  assert!(
    !ops.contains(&WatchOp::Unwatch(project.clone())),
    "root anchor project must not be unwatched: {ops:?}",
  );

  // Unsubscribing missing + barrier releases the entire chain cleanly.
  a.update((vec![], vec![barrier]), empty(), (vec![], vec![missing]))
    .await
    .expect("remove");
  a.sync().expect("sync remove");
  assert!(a.active_patterns().is_empty());
}

#[tokio::test]
async fn test_symlink_alias_shares_physical_watch_and_survives_context_withdrawal() {
  let (_temp, base, _) = fixture();
  let source = ip(&base, "source");
  let workspace = ip(&base, "workspace");
  let linked = ip(&base, "workspace/linked-src");
  let entry = ip(&base, "source/entry.js");
  fs::create_dir_all(&source).expect("mkdir source");
  fs::create_dir_all(&linked).expect("mkdir linked");
  fs::write(&entry, "v1").expect("write entry");

  // Order 1: `source` watched first, then `workspace/linked-src` shares same physical inode.
  {
    let (a, mock) = DirectoryAnalyzer::with_mock();
    mock.set_inode(source.clone(), 1, 42);
    mock.set_inode(linked.clone(), 1, 42);

    a.update((vec![entry.clone()], vec![]), empty(), empty())
      .await
      .expect("update");
    a.sync().expect("sync");
    assert_eq!(mock.take_ops(), vec![watch_nr(source.clone())]);
    assert_eq!(a.physical_watch_count(), 1);

    a.watch_context_subdirs(std::slice::from_ref(&linked))
      .expect("watch linked");
    assert!(
      mock.take_ops().is_empty(),
      "aliasing the same physical inode must not issue a duplicate backend.watch",
    );
    assert_eq!(a.physical_watch_count(), 1);

    a.unwatch_context_subdirs(std::slice::from_ref(&linked));
    assert!(
      mock.take_ops().is_empty(),
      "removing one symlink alias must not unwatch the surviving real directory",
    );
    assert_eq!(a.physical_watch_count(), 1);
    assert_eq!(
      a.active_patterns(),
      vec![(source.clone(), RecursiveMode::NonRecursive)]
    );

    a.update((vec![], vec![entry.clone()]), empty(), empty())
      .await
      .expect("remove entry");
    a.sync().expect("sync");
    assert_eq!(mock.take_ops(), vec![WatchOp::Unwatch(source.clone())]);
    assert_eq!(a.physical_watch_count(), 0);
  }

  // Order 2: `workspace/linked-src` watched first, `source` aliases it, then `linked` is withdrawn.
  // Events reported under the original `watched_path` (`linked`) must route to surviving `source`.
  {
    let (mut a, mock) = DirectoryAnalyzer::with_mock();
    mock.set_inode(source.clone(), 1, 42);
    mock.set_inode(linked.clone(), 1, 42);

    a.watch_context_subdirs(std::slice::from_ref(&linked))
      .expect("watch linked first");
    assert_eq!(mock.take_ops(), vec![watch_nr(linked.clone())]);

    a.update((vec![entry.clone()], vec![]), empty(), empty())
      .await
      .expect("add entry");
    a.sync().expect("sync");
    assert!(mock.take_ops().is_empty());

    a.unwatch_context_subdirs(std::slice::from_ref(&linked));
    assert!(mock.take_ops().is_empty());
    assert_eq!(a.physical_watch_count(), 1);

    fs::write(&entry, "v2").expect("edit entry");
    let linked_entry = ip(&base, "workspace/linked-src/entry.js");
    a.on_native_event(
      Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)))
        .add_path(linked_entry.as_ref().to_path_buf()),
    );
    let events = next_events(&mut a).await;
    assert_eq!(events, vec![(entry.clone(), FsEventKind::Change)]);

    a.update((vec![], vec![entry]), empty(), empty())
      .await
      .expect("remove entry");
    a.sync().expect("sync");
    assert_eq!(mock.take_ops(), vec![WatchOp::Unwatch(linked)]);
    assert_eq!(a.physical_watch_count(), 0);
  }
  let _ = workspace;
}

#[tokio::test]
async fn test_context_initial_scan_watches_subdirectory_before_reading_entries() {
  let (_temp, base, _) = fixture();
  let templates = ip(&base, "templates");
  let pages = ip(&base, "templates/pages");
  let one = ip(&base, "templates/pages/one.html");
  let two = ip(&base, "templates/pages/two.html");
  fs::create_dir_all(&pages).expect("mkdir pages");
  fs::write(&one, "one").expect("write one");
  fs::write(&two, "two").expect("write two");

  let pages_for_cb = pages.clone();
  let one_for_cb = one.clone();
  let two_for_cb = two.clone();
  let watched_before_entry_seen = Arc::new(AtomicBool::new(false));
  let flag_for_cb = Arc::clone(&watched_before_entry_seen);
  let ops_holder: Arc<std::sync::Mutex<Option<Arc<MockBackend>>>> =
    Arc::new(std::sync::Mutex::new(None));
  let ops_for_cb = Arc::clone(&ops_holder);

  let ignored = FsWatcherIgnored::Function(Arc::new(move |path| {
    let seen = InternedPath::from(path.as_str());
    if (seen == one_for_cb || seen == two_for_cb)
      && let Some(mock) = ops_for_cb.lock().expect("lock").as_ref()
    {
      let ops = mock.take_ops();
      if ops.contains(&watch_nr(pages_for_cb.clone())) {
        flag_for_cb.store(true, Ordering::SeqCst);
      }
    }
    Box::pin(async { false })
  }));

  let (a, mock) = DirectoryAnalyzer::with_ignored_and_mock(ignored);
  *ops_holder.lock().expect("lock") = Some(Arc::clone(&mock));

  a.update(empty(), (vec![templates.clone()], vec![]), empty())
    .await
    .expect("update");
  a.sync().expect("sync");
  let _ = mock.take_ops();

  let _ = a.scan_contexts(UNIX_EPOCH).await;
  assert!(
    watched_before_entry_seen.load(Ordering::SeqCst),
    "subdirectory must be watched before scan reads entries inside it",
  );
}

#[tokio::test]
async fn test_max_files_watch_reclaims_obsolete_watch_and_retries_replacement() {
  let (_temp, base, _) = fixture();
  let control = ip(&base, "control");
  let previous = ip(&base, "previous");
  let src = ip(&base, "src");
  let extra = ip(&base, "extra");
  for dir in [&control, &previous, &src, &extra] {
    fs::create_dir(dir).expect("mkdir");
  }
  let f_ctrl = ip(&base, "control/c.js");
  let f_prev = ip(&base, "previous/old.js");
  let f_src = ip(&base, "src/entry.js");
  let f_extra = ip(&base, "extra/e.js");

  let (a, mock) = DirectoryAnalyzer::with_mock();
  mock.set_quota(Some(2));

  a.update(
    (vec![f_ctrl.clone(), f_prev.clone()], vec![]),
    empty(),
    empty(),
  )
  .await
  .expect("initial");
  a.sync().expect("initial sync fills quota 2/2");
  let _ = mock.take_ops();

  // Equal-count replacement at quota=2: `previous` becomes obsolete, `src` replaces it.
  a.update((vec![f_src.clone()], vec![f_prev]), empty(), empty())
    .await
    .expect("swap");
  a.sync()
    .expect("equal-count replacement at quota must reclaim obsolete watch and succeed");

  let ops = mock.take_ops();
  assert_eq!(
    ops,
    vec![WatchOp::Unwatch(previous), watch_nr(src.clone())],
    "should reclaim obsolete watch on MaxFilesWatch and retry replacement",
  );
  let active = active_nr_set(&a);
  let expected: InternedPathSet = [control.clone(), src.clone()].into_iter().collect();
  assert_eq!(active, expected);

  // True over-quota addition (needs 3 watches with quota=2) must fail without dropping `control` or `src`.
  a.update((vec![f_extra], vec![]), empty(), empty())
    .await
    .expect("add extra");
  assert!(
    a.sync().is_err(),
    "exceeding quota with no obsolete watches must error"
  );
  let expected_retained: InternedPathSet = [control, src].into_iter().collect();
  assert_eq!(
    active_nr_set(&a),
    expected_retained,
    "retained watches must stay intact on over-quota error",
  );
}
