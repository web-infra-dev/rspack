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
  TimeInfoEntries, TimeInfoEntry, testing::watcher_counts,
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

fn safe_time_of(entries: &TimeInfoEntries, path: &Path) -> Option<u64> {
  entries.iter().find_map(|(name, entry)| {
    if Path::new(name) == path
      && let TimeInfoEntry::OnlySafeTimeEntry { safe_time } = entry
    {
      Some(*safe_time)
    } else {
      None
    }
  })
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

async fn wait_for_time_info(
  watcher: &FsWatcher,
  predicate: impl Fn(&TimeInfoEntries, &TimeInfoEntries) -> bool,
  context: &str,
) -> (TimeInfoEntries, TimeInfoEntries) {
  let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  loop {
    let entries = watcher.collect_time_info_entries();
    if predicate(&entries.0, &entries.1) {
      return entries;
    }
    assert!(
      tokio::time::Instant::now() < deadline,
      "timed out waiting for time_info ({context}), got {entries:?}"
    );
    tokio::time::sleep(Duration::from_millis(25)).await;
  }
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
  write_with_past_mtime(&file_b, "b0", 10);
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

  let link_b_file = pkg_a.join("toB/file_b.js");
  let link_a_file = pkg_b.join("toA/file_a.js");
  let _ = wait_for_time_info(
    &watcher,
    |files, _| has_entry(files, &link_b_file) && has_entry(files, &link_a_file),
    "mutual cycle projection",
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
  assert!(has_entry(&file_entries, &link_b_file));
  assert!(has_entry(&file_entries, &link_a_file));
  assert!(has_entry(&dir_entries, &pkg_a));
  assert!(has_entry(&dir_entries, &pkg_b));
  assert!(has_entry(&dir_entries, &pkg_a.join("toB")));
  assert!(has_entry(&dir_entries, &pkg_b.join("toA")));
  let scc_a = safe_time_of(&dir_entries, &pkg_a);
  let scc_b = safe_time_of(&dir_entries, &pkg_b);
  assert!(scc_a.is_some() && scc_a == scc_b && scc_a > Some(0));

  for dir in dirs {
    watcher
      .watch(
        (empty_paths(), empty_paths()),
        (empty_paths(), vec![dir].into_iter()),
        (empty_paths(), empty_paths()),
        SystemTime::now(),
        Box::new(events.clone()),
        Box::new(events.clone()),
      )
      .await;
  }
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
  watcher.close().await.expect("close watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}

#[tokio::test]
async fn indirect_ancestor_symlink_cycle_blocked_by_real_chain() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let watch_root = root.join("project");
  let app = watch_root.join("app");
  let outside = root.join("outside");
  fs::create_dir_all(&app).expect("create app");
  fs::create_dir_all(&outside).expect("create outside");
  let app_file = app.join("file.js");
  let ext_file = outside.join("ext.js");
  write_with_past_mtime(&app_file, "app0", 5);
  write_with_past_mtime(&ext_file, "ext0", 5);
  symlink(&outside, app.join("to_ext")).expect("symlink to_ext");
  symlink(&watch_root, outside.join("back_to_root")).expect("symlink back_to_root");

  let (watcher, events, mut rx) = new_follow_watcher();
  let root_interned = InternedPath::from(&watch_root);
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

  let projected_ext = app.join("to_ext/ext.js");
  let (file_entries, _) = wait_for_time_info(
    &watcher,
    |files, _| has_entry(files, &projected_ext),
    "indirect external symlink projection",
  )
  .await;
  assert!(!has_entry(
    &file_entries,
    &app.join("to_ext/back_to_root/app/file.js")
  ));

  tokio::time::sleep(Duration::from_millis(80)).await;
  events.clear();
  fs::write(&ext_file, "ext1").expect("edit outside/ext.js");
  wait_until_changed(&events, &mut rx, &[&watch_root], &[&ext_file]).await;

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

  let link1_mod = link1.join("mod.js");
  let link2_mod = link2.join("mod.js");
  wait_for_time_info(
    &watcher,
    |files, _| has_entry(files, &shared_file) && has_entry(files, &link1_mod),
    "initial link1 ownership",
  )
  .await;

  symlink(&shared, &link2).expect("symlink link2");
  wait_for_time_info(
    &watcher,
    |files, _| has_entry(files, &link1_mod) && has_entry(files, &link2_mod),
    "link2 waiting projection",
  )
  .await;

  // Unlink link1 on disk so ownership transfers to link2 inside SymlinkScope.
  fs::remove_file(&link1).expect("unlink link1");
  wait_for_time_info(
    &watcher,
    |files, _| !has_entry(files, &link1_mod) && has_entry(files, &link2_mod),
    "handover to link2",
  )
  .await;

  tokio::time::sleep(Duration::from_millis(80)).await;
  events.clear();
  fs::write(&shared_file, "v1").expect("edit shared mod.js");
  wait_until_changed(&events, &mut rx, &[&mount], &[&shared_file]).await;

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
  watcher.close().await.expect("close watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}
