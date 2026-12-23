#![cfg(unix)]

use std::{
  fs,
  os::unix::fs::symlink,
  sync::{Arc, Mutex},
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
  TimeInfoEntries, TimeInfoEntry,
  testing::{symlink_scope_count, watcher_counts},
};
use tokio::sync::mpsc;

#[derive(Clone, Default)]
struct TestEvents {
  changed: Arc<Mutex<Vec<String>>>,
  raw_changed: Arc<Mutex<Vec<String>>>,
  notify_tx: Option<mpsc::UnboundedSender<()>>,
}

impl TestEvents {
  fn with_notifier() -> (Self, mpsc::UnboundedReceiver<()>) {
    let (tx, rx) = mpsc::unbounded_channel();
    (
      Self {
        changed: Arc::new(Mutex::new(Vec::new())),
        raw_changed: Arc::new(Mutex::new(Vec::new())),
        notify_tx: Some(tx),
      },
      rx,
    )
  }

  fn clear(&self) {
    self.changed.lock().expect("lock changed").clear();
    self.raw_changed.lock().expect("lock raw_changed").clear();
  }

  fn has_changed(&self, path: &Path) -> bool {
    self
      .changed
      .lock()
      .expect("lock changed")
      .iter()
      .any(|item| Path::new(item) == path)
  }

  fn has_raw_changed(&self, path: &Path) -> bool {
    self
      .raw_changed
      .lock()
      .expect("lock raw_changed")
      .iter()
      .any(|item| Path::new(item) == path)
  }

  fn snapshot(&self) -> (Vec<String>, Vec<String>) {
    (
      self.changed.lock().expect("lock changed").clone(),
      self.raw_changed.lock().expect("lock raw_changed").clone(),
    )
  }
}

impl EventAggregateHandler for TestEvents {
  fn on_event_handle(&self, changed: FxHashSet<String>, _deleted: FxHashSet<String>) {
    self.changed.lock().expect("lock changed").extend(changed);
    if let Some(tx) = &self.notify_tx {
      let _ = tx.send(());
    }
  }
}

impl EventHandler for TestEvents {
  fn on_change(&self, changed_file: String) -> rspack_error::Result<()> {
    self
      .raw_changed
      .lock()
      .expect("lock raw_changed")
      .push(changed_file);
    if let Some(tx) = &self.notify_tx {
      let _ = tx.send(());
    }
    Ok(())
  }
}

fn new_follow_watcher() -> (FsWatcher, TestEvents, mpsc::UnboundedReceiver<()>) {
  let (events, rx) = TestEvents::with_notifier();
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      aggregate_timeout: Some(50),
      ..Default::default()
    },
    FsWatcherIgnored::None,
  );
  (watcher, events, rx)
}

fn empty_paths() -> std::vec::IntoIter<InternedPath> {
  Vec::new().into_iter()
}

fn has_entry(entries: &TimeInfoEntries, path: &Path) -> bool {
  entries.iter().any(|(name, _)| Path::new(name) == path)
}

fn entries_for<'a>(entries: &'a TimeInfoEntries, path: &Path) -> Vec<&'a TimeInfoEntry> {
  entries
    .iter()
    .filter(|(name, _)| Path::new(name) == path)
    .map(|(_, entry)| entry)
    .collect()
}

fn write_with_past_mtime(path: &Path, content: &str, age_secs: u64) {
  fs::write(path, content).expect("write file");
  let past = SystemTime::now() - Duration::from_secs(age_secs);
  fs::OpenOptions::new()
    .write(true)
    .open(path)
    .expect("open file")
    .set_modified(past)
    .expect("set mtime");
}

async fn wait_until_changed(
  events: &TestEvents,
  rx: &mut mpsc::UnboundedReceiver<()>,
  expected_aggregated: &[&Path],
  expected_raw: &[&Path],
) {
  let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  loop {
    if expected_aggregated
      .iter()
      .all(|path| events.has_changed(path))
      && expected_raw.iter().all(|path| events.has_raw_changed(path))
    {
      return;
    }
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    assert!(
      !remaining.is_zero(),
      "timed out waiting for aggregated={expected_aggregated:?}, raw={expected_raw:?}, got {:?}",
      events.snapshot()
    );
    let _ = tokio::time::timeout(remaining, rx.recv()).await;
  }
}

#[tokio::test]
async fn mutual_cross_context_cycle_does_not_loop_and_cleans_up() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let pkg_a = root.join("pkgA");
  let pkg_b = root.join("pkgB");
  fs::create_dir(&pkg_a).expect("create pkgA");
  fs::create_dir(&pkg_b).expect("create pkgB");
  let file_a = pkg_a.join("file_a.js");
  let file_b = pkg_b.join("file_b.js");
  write_with_past_mtime(&file_a, "a0", 5);
  write_with_past_mtime(&file_b, "b0", 5);
  symlink(&pkg_b, pkg_a.join("toB")).expect("symlink toB");
  symlink(&pkg_a, pkg_b.join("toA")).expect("symlink toA");

  let (watcher, events, mut rx) = new_follow_watcher();
  let dirs = vec![InternedPath::from(&pkg_a), InternedPath::from(&pkg_b)];
  watcher
    .watch(
      (empty_paths(), empty_paths()),
      (dirs.clone().into_iter(), empty_paths()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;

  tokio::time::sleep(Duration::from_millis(80)).await;
  events.clear();
  fs::write(&file_a, "a1").expect("edit file_a");
  fs::write(&file_b, "b1").expect("edit file_b");

  wait_until_changed(&events, &mut rx, &[&pkg_a, &pkg_b], &[&file_a, &file_b]).await;

  let (file_entries, dir_entries) = watcher.collect_time_info_entries();
  assert!(has_entry(&file_entries, &file_a));
  assert!(has_entry(&file_entries, &file_b));
  assert!(has_entry(&dir_entries, &pkg_a));
  assert!(has_entry(&dir_entries, &pkg_b));

  watcher
    .watch(
      (empty_paths(), empty_paths()),
      (empty_paths(), dirs.into_iter()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;
  assert_eq!(symlink_scope_count(&watcher), 0);
  watcher.close().await.expect("close watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}

#[tokio::test]
async fn single_tree_ancestor_symlink_cycle_routes_edits_and_cleans_up() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let sub = root.join("sub");
  let nested = sub.join("nested");
  fs::create_dir_all(&nested).expect("create nested");
  let top_file = root.join("top.js");
  let deep_file = nested.join("deep.js");
  write_with_past_mtime(&top_file, "top0", 5);
  write_with_past_mtime(&deep_file, "deep0", 5);
  symlink(&root, sub.join("back")).expect("ancestor cycle symlink");

  let (watcher, events, mut rx) = new_follow_watcher();
  let root_interned = InternedPath::from(&root);
  watcher
    .watch(
      (empty_paths(), empty_paths()),
      (vec![root_interned.clone()].into_iter(), empty_paths()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;

  tokio::time::sleep(Duration::from_millis(80)).await;
  events.clear();
  fs::write(&top_file, "top1").expect("edit top");
  fs::write(&deep_file, "deep1").expect("edit deep");

  wait_until_changed(&events, &mut rx, &[&root], &[&top_file, &deep_file]).await;

  let (file_entries, dir_entries) = watcher.collect_time_info_entries();
  assert!(has_entry(&file_entries, &top_file));
  assert!(has_entry(&file_entries, &deep_file));
  assert!(has_entry(&dir_entries, &root));
  assert!(has_entry(&dir_entries, &sub));

  watcher
    .watch(
      (empty_paths(), empty_paths()),
      (empty_paths(), vec![root_interned].into_iter()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;
  assert_eq!(symlink_scope_count(&watcher), 0);
  watcher.close().await.expect("close watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}

#[tokio::test]
async fn diamond_symlink_owner_handover_preserves_target_notifications() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let shared = root.join("shared");
  let mount = root.join("mount");
  fs::create_dir(&shared).expect("create shared");
  fs::create_dir(&mount).expect("create mount");
  let shared_file = shared.join("mod.js");
  write_with_past_mtime(&shared_file, "v0", 5);

  let link1 = mount.join("link1");
  let link2 = mount.join("link2");
  symlink(&shared, &link1).expect("symlink link1");
  symlink(&shared, &link2).expect("symlink link2");

  let (watcher, events, mut rx) = new_follow_watcher();
  let mount_interned = InternedPath::from(&mount);
  watcher
    .watch(
      (empty_paths(), empty_paths()),
      (vec![mount_interned.clone()].into_iter(), empty_paths()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;

  tokio::time::sleep(Duration::from_millis(80)).await;

  let (file_entries, dir_entries) = watcher.collect_time_info_entries();
  let link1_owned = has_entry(&dir_entries, &link1);
  let link2_owned = has_entry(&dir_entries, &link2);
  assert_ne!(
    link1_owned, link2_owned,
    "exactly one diamond alias should own the shared target: dirs={dir_entries:?}"
  );
  let (owner_link, waiting_link) = if link1_owned {
    (&link1, &link2)
  } else {
    (&link2, &link1)
  };
  let owner_mod = owner_link.join("mod.js");
  let waiting_mod = waiting_link.join("mod.js");

  assert!(has_entry(&dir_entries, &mount));
  assert!(matches!(
    entries_for(&dir_entries, owner_link).as_slice(),
    [TimeInfoEntry::OnlySafeTimeEntry { .. }]
  ));
  assert!(!has_entry(&dir_entries, waiting_link));
  assert!(!has_entry(&dir_entries, &shared));

  assert!(matches!(
    entries_for(&file_entries, &owner_mod).as_slice(),
    [TimeInfoEntry::Entry { .. }]
  ));
  assert_eq!(
    entries_for(&file_entries, owner_link),
    vec![&TimeInfoEntry::ExistenceOnlyTimeEntry]
  );
  assert!(
    matches!(
      entries_for(&file_entries, waiting_link).as_slice(),
      [TimeInfoEntry::Entry { .. }]
    ),
    "unfollowed diamond alias should be recorded as a file entry: files={file_entries:?}"
  );
  assert!(!has_entry(&file_entries, &waiting_mod));
  assert!(!has_entry(&file_entries, &shared_file));

  events.clear();
  fs::write(&shared_file, "v1").expect("edit shared mod.js before handover");
  wait_until_changed(&events, &mut rx, &[&mount], &[&owner_mod]).await;

  events.clear();
  fs::remove_file(owner_link).expect("unlink owner link");
  wait_until_changed(&events, &mut rx, &[&mount], &[]).await;

  events.clear();
  fs::write(&shared_file, "v2").expect("edit shared mod.js after handover");
  wait_until_changed(&events, &mut rx, &[&mount], &[&waiting_mod]).await;

  let (file_entries_after, dir_entries_after) = watcher.collect_time_info_entries();
  assert!(has_entry(&dir_entries_after, &mount));
  assert!(matches!(
    entries_for(&dir_entries_after, waiting_link).as_slice(),
    [TimeInfoEntry::OnlySafeTimeEntry { .. }]
  ));
  assert!(!has_entry(&dir_entries_after, owner_link));
  assert!(!has_entry(&dir_entries_after, &shared));

  assert!(matches!(
    entries_for(&file_entries_after, &waiting_mod).as_slice(),
    [TimeInfoEntry::Entry { .. }]
  ));
  assert_eq!(
    entries_for(&file_entries_after, waiting_link),
    vec![&TimeInfoEntry::ExistenceOnlyTimeEntry],
    "promoted diamond alias should transition cleanly to a directory entry: files={file_entries_after:?}"
  );
  assert!(!has_entry(&file_entries_after, owner_link));
  assert!(!has_entry(&file_entries_after, &owner_mod));
  assert!(!has_entry(&file_entries_after, &shared_file));

  watcher
    .watch(
      (empty_paths(), empty_paths()),
      (empty_paths(), vec![mount_interned].into_iter()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;
  assert_eq!(symlink_scope_count(&watcher), 0);
  watcher.close().await.expect("close watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}

#[tokio::test]
async fn multi_level_absent_parent_guard_chain_recovers_and_cleans_up() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let target_file = root.join("a/b/c/file.js");
  let target_interned = InternedPath::from(&target_file);

  let (watcher, events, mut rx) = new_follow_watcher();
  watcher
    .watch(
      (vec![target_interned.clone()].into_iter(), empty_paths()),
      (empty_paths(), empty_paths()),
      (vec![target_interned.clone()].into_iter(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;

  tokio::time::sleep(Duration::from_millis(80)).await;
  events.clear();
  fs::create_dir_all(target_file.parent().expect("parent")).expect("create a/b/c");
  write_with_past_mtime(&target_file, "v1", 2);

  wait_until_changed(&events, &mut rx, &[&target_file], &[&target_file]).await;

  tokio::time::sleep(Duration::from_millis(80)).await;
  events.clear();
  fs::write(&target_file, "v2").expect("edit recovered file");
  wait_until_changed(&events, &mut rx, &[&target_file], &[&target_file]).await;

  watcher
    .watch(
      (empty_paths(), vec![target_interned.clone()].into_iter()),
      (empty_paths(), empty_paths()),
      (empty_paths(), vec![target_interned].into_iter()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;
  assert_eq!(symlink_scope_count(&watcher), 0);
  watcher.close().await.expect("close watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}

#[cfg(unix)]
#[tokio::test]
async fn context_directory_symlink_reports_logical_prefix_raw_event() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let ctx = root.join("ctx");
  let outside = root.join("outside");
  let target_file = outside.join("deep.js");
  fs::create_dir(&ctx).expect("create ctx");
  fs::create_dir(&outside).expect("create outside");
  write_with_past_mtime(&target_file, "v0", 5);
  let linked_dir = ctx.join("linked");
  symlink(&outside, &linked_dir).expect("symlink linked");

  let (watcher, events, mut rx) = new_follow_watcher();
  let ctx_interned = InternedPath::from(&ctx);
  watcher
    .watch(
      (empty_paths(), empty_paths()),
      (vec![ctx_interned.clone()].into_iter(), empty_paths()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;

  tokio::time::sleep(Duration::from_millis(80)).await;
  events.clear();
  fs::write(&target_file, "v1").expect("edit deep.js");
  let logical_file = linked_dir.join("deep.js");
  wait_until_changed(&events, &mut rx, &[&ctx], &[&logical_file]).await;

  watcher
    .watch(
      (empty_paths(), empty_paths()),
      (empty_paths(), vec![ctx_interned].into_iter()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;
  assert_eq!(symlink_scope_count(&watcher), 0);
  watcher.close().await.expect("close watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}
