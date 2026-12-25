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

  fn raw_changed_snapshot(&self) -> Vec<String> {
    self.raw_changed.lock().expect("lock raw_changed").clone()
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

async fn watch_dirs(
  watcher: &FsWatcher,
  events: &TestEvents,
  add: Vec<InternedPath>,
  remove: Vec<InternedPath>,
) {
  watcher
    .watch(
      (empty_paths(), empty_paths()),
      (add.into_iter(), remove.into_iter()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;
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

/// 1) Root moves up: `[first/second] -> [first]` must merge `second` into `first`'s scope
/// so `first/link` and `first/second/pkg` share a single owner for `shared`.
#[tokio::test]
async fn root_move_up_merges_symlink_scope_to_single_owner() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let shared = root.join("shared");
  let first = root.join("first");
  let second = first.join("second");
  fs::create_dir(&shared).expect("create shared");
  fs::create_dir_all(&second).expect("create first/second");
  let shared_file = shared.join("mod.js");
  write_with_past_mtime(&shared_file, "v0", 5);

  let link_top = first.join("link");
  let link_nested = second.join("pkg");
  symlink(&shared, &link_top).expect("symlink first/link");
  symlink(&shared, &link_nested).expect("symlink first/second/pkg");

  let (watcher, events, mut rx) = new_follow_watcher();
  let first_i = InternedPath::from(&first);
  let second_i = InternedPath::from(&second);

  watch_dirs(&watcher, &events, vec![second_i.clone()], vec![]).await;
  tokio::time::sleep(Duration::from_millis(80)).await;

  watch_dirs(&watcher, &events, vec![first_i.clone()], vec![second_i]).await;
  tokio::time::sleep(Duration::from_millis(120)).await;

  let (file_entries, dir_entries) = watcher.collect_time_info_entries();
  let top_owned = has_entry(&dir_entries, &link_top);
  let nested_owned = has_entry(&dir_entries, &link_nested);
  assert_ne!(
    top_owned, nested_owned,
    "root move up [second] -> [first] must keep exactly one owner: dirs={dir_entries:?}"
  );
  let (owner, waiter) = if top_owned {
    (&link_top, &link_nested)
  } else {
    (&link_nested, &link_top)
  };
  let owner_mod = owner.join("mod.js");
  let waiter_mod = waiter.join("mod.js");
  assert!(has_entry(&file_entries, &owner_mod));
  assert!(!has_entry(&file_entries, &waiter_mod));
  assert!(matches!(
    entries_for(&file_entries, waiter).as_slice(),
    [TimeInfoEntry::Entry { .. }]
  ));

  events.clear();
  fs::write(&shared_file, "v1").expect("edit shared mod.js");
  wait_until_changed(&events, &mut rx, &[&first], &[&owner_mod]).await;
  tokio::time::sleep(Duration::from_millis(80)).await;
  assert!(
    !events.has_raw_changed(&waiter_mod),
    "waiting alias must not also emit raw events: {:?}",
    events.raw_changed_snapshot()
  );

  // Removing the surviving owner must still hand over to the other alias.
  events.clear();
  fs::remove_file(owner).expect("unlink owner");
  wait_until_changed(&events, &mut rx, &[&first], &[]).await;

  events.clear();
  fs::write(&shared_file, "v2").expect("edit shared after handover");
  wait_until_changed(&events, &mut rx, &[&first], &[&waiter_mod]).await;

  watch_dirs(&watcher, &events, vec![], vec![first_i]).await;
  assert_eq!(symlink_scope_count(&watcher), 0);
  watcher.close().await.expect("close watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}

/// 2) Root moves down: `[first] -> [first/second]` must leave `first/second/pkg` as owner.
#[tokio::test]
async fn root_move_down_hands_over_owner_to_remaining_subtree() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let shared = root.join("shared");
  let first = root.join("first");
  let second = first.join("second");
  fs::create_dir(&shared).expect("create shared");
  fs::create_dir_all(&second).expect("create first/second");
  let shared_file = shared.join("mod.js");
  write_with_past_mtime(&shared_file, "v0", 5);

  let link_top = first.join("link");
  let link_nested = second.join("pkg");
  symlink(&shared, &link_top).expect("symlink first/link");
  symlink(&shared, &link_nested).expect("symlink first/second/pkg");

  let (watcher, events, mut rx) = new_follow_watcher();
  let first_i = InternedPath::from(&first);
  let second_i = InternedPath::from(&second);

  watch_dirs(&watcher, &events, vec![first_i.clone()], vec![]).await;
  tokio::time::sleep(Duration::from_millis(80)).await;

  watch_dirs(&watcher, &events, vec![second_i.clone()], vec![first_i]).await;
  tokio::time::sleep(Duration::from_millis(120)).await;

  let nested_mod = link_nested.join("mod.js");
  let (file_entries, dir_entries) = watcher.collect_time_info_entries();
  assert!(
    has_entry(&dir_entries, &link_nested),
    "first/second/pkg must own shared after moving root down: dirs={dir_entries:?}"
  );
  assert!(has_entry(&file_entries, &nested_mod));
  assert!(!has_entry(&dir_entries, &link_top));

  events.clear();
  fs::write(&shared_file, "v1").expect("edit shared mod.js");
  wait_until_changed(&events, &mut rx, &[&second], &[&nested_mod]).await;

  watch_dirs(&watcher, &events, vec![], vec![second_i]).await;
  assert_eq!(symlink_scope_count(&watcher), 0);
  watcher.close().await.expect("close watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}

/// 3) Multiple trees merge: `[first/subA, first/subB] -> [first]` must resolve
/// conflicting owners down to a single owner and preserve handover.
#[tokio::test]
async fn merging_multiple_watched_trees_resolves_owner_conflict() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let shared = root.join("shared");
  let first = root.join("first");
  let sub_a = first.join("subA");
  let sub_b = first.join("subB");
  fs::create_dir(&shared).expect("create shared");
  fs::create_dir_all(&sub_a).expect("create subA");
  fs::create_dir_all(&sub_b).expect("create subB");
  let shared_file = shared.join("mod.js");
  write_with_past_mtime(&shared_file, "v0", 5);

  let link_a = sub_a.join("link");
  let link_b = sub_b.join("link");
  symlink(&shared, &link_a).expect("symlink subA/link");
  symlink(&shared, &link_b).expect("symlink subB/link");

  let (watcher, events, mut rx) = new_follow_watcher();
  let first_i = InternedPath::from(&first);
  let sub_a_i = InternedPath::from(&sub_a);
  let sub_b_i = InternedPath::from(&sub_b);

  // Initially two independent watched roots: both subA/link and subB/link own `shared`.
  watch_dirs(
    &watcher,
    &events,
    vec![sub_a_i.clone(), sub_b_i.clone()],
    vec![],
  )
  .await;
  tokio::time::sleep(Duration::from_millis(80)).await;
  let (_, dirs_before) = watcher.collect_time_info_entries();
  assert!(has_entry(&dirs_before, &link_a));
  assert!(has_entry(&dirs_before, &link_b));

  // Merge both trees into parent root `first`.
  watch_dirs(
    &watcher,
    &events,
    vec![first_i.clone()],
    vec![sub_a_i, sub_b_i],
  )
  .await;
  tokio::time::sleep(Duration::from_millis(120)).await;

  let (file_entries, dir_entries) = watcher.collect_time_info_entries();
  let a_owned = has_entry(&dir_entries, &link_a);
  let b_owned = has_entry(&dir_entries, &link_b);
  assert_ne!(
    a_owned, b_owned,
    "merged tree must have exactly one owner: dirs={dir_entries:?}"
  );
  let (owner, waiter) = if a_owned {
    (&link_a, &link_b)
  } else {
    (&link_b, &link_a)
  };
  let owner_mod = owner.join("mod.js");
  let waiter_mod = waiter.join("mod.js");
  assert!(has_entry(&file_entries, &owner_mod));
  assert!(!has_entry(&file_entries, &waiter_mod));
  assert!(matches!(
    entries_for(&file_entries, waiter).as_slice(),
    [TimeInfoEntry::Entry { .. }]
  ));

  events.clear();
  fs::write(&shared_file, "v1").expect("edit shared after merge");
  wait_until_changed(&events, &mut rx, &[&first], &[&owner_mod]).await;
  tokio::time::sleep(Duration::from_millis(80)).await;
  assert!(!events.has_raw_changed(&waiter_mod));

  // Unlink owner -> surviving waiter must take over.
  events.clear();
  fs::remove_file(owner).expect("unlink merged owner");
  wait_until_changed(&events, &mut rx, &[&first], &[]).await;

  events.clear();
  fs::write(&shared_file, "v2").expect("edit shared after merged handover");
  wait_until_changed(&events, &mut rx, &[&first], &[&waiter_mod]).await;

  watch_dirs(&watcher, &events, vec![], vec![first_i]).await;
  assert_eq!(symlink_scope_count(&watcher), 0);
  watcher.close().await.expect("close watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}

/// 4) Single tree splits: `[first] -> [first/subA, first/subB]` must split the shared
/// scope so the previously waiting alias becomes an independent owner in its own root.
#[tokio::test]
async fn splitting_watched_tree_promotes_waiting_alias_in_new_scope() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let shared = root.join("shared");
  let first = root.join("first");
  let sub_a = first.join("subA");
  let sub_b = first.join("subB");
  fs::create_dir(&shared).expect("create shared");
  fs::create_dir_all(&sub_a).expect("create subA");
  fs::create_dir_all(&sub_b).expect("create subB");
  let shared_file = shared.join("mod.js");
  write_with_past_mtime(&shared_file, "v0", 5);

  let link_a = sub_a.join("link");
  let link_b = sub_b.join("link");
  symlink(&shared, &link_a).expect("symlink subA/link");
  symlink(&shared, &link_b).expect("symlink subB/link");

  let (watcher, events, mut rx) = new_follow_watcher();
  let first_i = InternedPath::from(&first);
  let sub_a_i = InternedPath::from(&sub_a);
  let sub_b_i = InternedPath::from(&sub_b);

  watch_dirs(&watcher, &events, vec![first_i.clone()], vec![]).await;
  tokio::time::sleep(Duration::from_millis(80)).await;
  let (_, dirs_before) = watcher.collect_time_info_entries();
  assert_ne!(
    has_entry(&dirs_before, &link_a),
    has_entry(&dirs_before, &link_b),
    "single watched root must start with exactly one owner: dirs={dirs_before:?}"
  );

  // Split into two independent roots `[subA, subB]`.
  watch_dirs(
    &watcher,
    &events,
    vec![sub_a_i.clone(), sub_b_i.clone()],
    vec![first_i],
  )
  .await;
  tokio::time::sleep(Duration::from_millis(120)).await;

  let mod_a = link_a.join("mod.js");
  let mod_b = link_b.join("mod.js");
  let (file_entries, dir_entries) = watcher.collect_time_info_entries();
  assert!(
    has_entry(&dir_entries, &link_a) && has_entry(&dir_entries, &link_b),
    "splitting tree must promote both aliases to independent owners: dirs={dir_entries:?}"
  );
  assert!(has_entry(&file_entries, &mod_a));
  assert!(has_entry(&file_entries, &mod_b));

  events.clear();
  fs::write(&shared_file, "v1").expect("edit shared after split");
  wait_until_changed(&events, &mut rx, &[&sub_a, &sub_b], &[&mod_a, &mod_b]).await;

  watch_dirs(&watcher, &events, vec![], vec![sub_a_i, sub_b_i]).await;
  assert_eq!(symlink_scope_count(&watcher), 0);
  watcher.close().await.expect("close watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}

#[tokio::test]
async fn adding_ancestor_keeps_explicit_child_scope_until_unwatch() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let shared = root.join("shared");
  let first = root.join("first");
  let second = first.join("second");
  fs::create_dir(&shared).expect("create shared");
  fs::create_dir_all(&second).expect("create first/second");
  let shared_file = shared.join("mod.js");
  write_with_past_mtime(&shared_file, "v0", 5);

  let link_top = first.join("link");
  let link_nested = second.join("pkg");
  symlink(&shared, &link_top).expect("symlink first/link");
  symlink(&shared, &link_nested).expect("symlink first/second/pkg");

  let (watcher, events, mut rx) = new_follow_watcher();
  let first_i = InternedPath::from(&first);
  let second_i = InternedPath::from(&second);

  let top_file = link_top.join("mod.js");
  let nested_file = link_nested.join("mod.js");
  for (dir, file) in [(&second_i, &nested_file), (&first_i, &top_file)] {
    watch_dirs(&watcher, &events, vec![dir.clone()], vec![]).await;
    tokio::time::timeout(Duration::from_secs(5), async {
      while !has_entry(&watcher.collect_time_info_entries().0, file) {
        tokio::time::sleep(Duration::from_millis(10)).await;
      }
    })
    .await
    .expect("explicit context must follow its own alias");
  }
  assert_eq!(symlink_scope_count(&watcher), 2);
  watcher.take_aggregated();
  events.clear();
  fs::write(&shared_file, "v1").expect("edit shared target");
  wait_until_changed(
    &events,
    &mut rx,
    &[&first, &second],
    &[&top_file, &nested_file],
  )
  .await;

  watch_dirs(&watcher, &events, vec![], vec![second_i]).await;
  assert_eq!(symlink_scope_count(&watcher), 1);
  let (files, dirs) = watcher.collect_time_info_entries();
  assert_ne!(has_entry(&dirs, &link_top), has_entry(&dirs, &link_nested));
  assert_ne!(
    has_entry(&files, &top_file),
    has_entry(&files, &nested_file)
  );
  let owner_file = if has_entry(&dirs, &link_top) {
    &top_file
  } else {
    &nested_file
  };
  events.clear();
  fs::write(&shared_file, "v2").expect("edit after removing child context");
  wait_until_changed(&events, &mut rx, &[&first], &[owner_file]).await;

  watch_dirs(&watcher, &events, vec![], vec![first_i]).await;
  assert_eq!(symlink_scope_count(&watcher), 0);
  watcher.close().await.expect("close watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}

/// 6) Replacing a followed directory symlink with a real directory during an in-place
/// swap (`mv ctx ctx_old && mv ctx_new ctx`) must tear down the old symlink `DirNode`
/// so edits to the new real directory notify and the old external target stops firing.
#[tokio::test]
async fn swapping_followed_dir_symlink_with_real_dir_updates_watch_and_snapshot() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let outside = root.join("outside");
  let ctx = root.join("ctx");
  let ctx_old = root.join("ctx_old");
  let ctx_new = root.join("ctx_new");
  fs::create_dir(&outside).expect("create outside");
  fs::create_dir(&ctx).expect("create ctx");
  let old_real = outside.join("old.js");
  write_with_past_mtime(&old_real, "old0", 5);
  let linked = ctx.join("linked");
  symlink(&outside, &linked).expect("symlink ctx/linked");

  let new_real_dir = ctx_new.join("linked");
  fs::create_dir_all(&new_real_dir).expect("create ctx_new/linked");
  write_with_past_mtime(&new_real_dir.join("new.js"), "new0", 5);

  let (watcher, events, mut rx) = new_follow_watcher();
  let ctx_i = InternedPath::from(&ctx);
  watch_dirs(&watcher, &events, vec![ctx_i.clone()], vec![]).await;
  tokio::time::sleep(Duration::from_millis(80)).await;

  let linked_old = linked.join("old.js");
  let linked_new = linked.join("new.js");
  let (files_before, _) = watcher.collect_time_info_entries();
  assert!(has_entry(&files_before, &linked_old));

  // Swap `ctx` in-place so `ctx/linked` transitions from symlink -> real directory.
  events.clear();
  fs::rename(&ctx, &ctx_old).expect("move ctx to ctx_old");
  fs::rename(&ctx_new, &ctx).expect("move ctx_new to ctx");
  wait_until_changed(&events, &mut rx, &[&ctx], &[]).await;
  tokio::time::sleep(Duration::from_millis(120)).await;

  let (files_after, _) = watcher.collect_time_info_entries();
  assert!(
    has_entry(&files_after, &linked_new),
    "new real directory file must appear in snapshot: {files_after:?}"
  );
  assert!(
    !has_entry(&files_after, &linked_old),
    "old external symlink file must be removed from snapshot: {files_after:?}"
  );

  events.clear();
  fs::write(&old_real, "old1").expect("edit old external file");
  tokio::time::sleep(Duration::from_millis(120)).await;
  assert!(
    !events.has_raw_changed(&linked_old),
    "editing old external target must not emit phantom events: {:?}",
    events.raw_changed_snapshot()
  );

  events.clear();
  fs::write(&linked_new, "new1").expect("edit new real dir file");
  wait_until_changed(&events, &mut rx, &[&ctx], &[&linked_new]).await;

  watch_dirs(&watcher, &events, vec![], vec![ctx_i]).await;
  assert_eq!(symlink_scope_count(&watcher), 0);
  watcher.close().await.expect("close watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}

/// 7) Re-watching a directory kept alive by a pinned file subscription must resolve
/// `KnownOnly` directory symlinks during `start_descending` so unchanged files inside
/// followed symlink targets do not emit spurious `change` events.
#[tokio::test]
async fn rewatching_pinned_context_with_dir_symlink_emits_no_spurious_target_file_changes() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let outside = root.join("outside");
  let ctx = root.join("ctx");
  fs::create_dir(&outside).expect("create outside");
  fs::create_dir(&ctx).expect("create ctx");
  let keep = ctx.join("keep.js");
  let old_real = outside.join("old.js");
  write_with_past_mtime(&keep, "keep0", 5);
  write_with_past_mtime(&old_real, "old0", 5);
  let linked = ctx.join("linked");
  symlink(&outside, &linked).expect("symlink ctx/linked");

  let (watcher, events, _rx) = new_follow_watcher();
  let ctx_i = InternedPath::from(&ctx);
  let keep_i = InternedPath::from(&keep);

  watcher
    .watch(
      (vec![keep_i.clone()].into_iter(), empty_paths()),
      (vec![ctx_i.clone()].into_iter(), empty_paths()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;
  tokio::time::sleep(Duration::from_millis(80)).await;

  // Unwatch `ctx` while keeping `ctx/keep.js` pinned so `ctx`'s DirNode stays alive.
  watch_dirs(&watcher, &events, vec![], vec![ctx_i.clone()]).await;
  tokio::time::sleep(Duration::from_millis(80)).await;

  // Re-watch `ctx` with nothing changed on disk.
  events.clear();
  watch_dirs(&watcher, &events, vec![ctx_i.clone()], vec![]).await;
  tokio::time::sleep(Duration::from_millis(150)).await;

  let linked_old = linked.join("old.js");
  assert!(
    !events.has_raw_changed(&linked_old),
    "unchanged file inside symlinked target must not emit spurious change: {:?}",
    events.snapshot()
  );

  watcher
    .watch(
      (empty_paths(), vec![keep_i].into_iter()),
      (empty_paths(), vec![ctx_i].into_iter()),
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

/// 8) Creating a directory symlink inside an already-watched context after initial
/// `watch()` (e.g. `pnpm add` / `npm link`) must follow the target, project its
/// entries into `collect_time_info_entries()`, and participate in `SymlinkScope` handover.
#[tokio::test]
async fn directory_symlink_created_after_initial_watch_is_followed() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let outside = root.join("outside");
  let ctx = root.join("ctx");
  fs::create_dir(&outside).expect("create outside");
  fs::create_dir(&ctx).expect("create ctx");
  let deep_real = outside.join("deep.js");
  write_with_past_mtime(&deep_real, "v0", 5);

  let (watcher, events, mut rx) = new_follow_watcher();
  let ctx_i = InternedPath::from(&ctx);
  watch_dirs(&watcher, &events, vec![ctx_i.clone()], vec![]).await;
  tokio::time::sleep(Duration::from_millis(80)).await;

  let linked = ctx.join("linked");
  let linked_deep = linked.join("deep.js");
  events.clear();
  symlink(&outside, &linked).expect("create runtime dir symlink");
  wait_until_changed(&events, &mut rx, &[&ctx], &[&linked_deep]).await;

  let (file_entries, dir_entries) = watcher.collect_time_info_entries();
  assert!(
    has_entry(&dir_entries, &linked),
    "runtime-created dir symlink must appear in dir timestamps: {dir_entries:?}"
  );
  assert!(
    has_entry(&file_entries, &linked_deep),
    "files under runtime-created dir symlink must appear in file timestamps: {file_entries:?}"
  );

  events.clear();
  fs::write(&deep_real, "v1").expect("edit deep.js via runtime dir symlink");
  wait_until_changed(&events, &mut rx, &[&ctx], &[&linked_deep]).await;

  // Adding a second runtime alias to the same target must wait in SymlinkScope and take over on unlink.
  let linked2 = ctx.join("linked2");
  let linked2_deep = linked2.join("deep.js");
  events.clear();
  symlink(&outside, &linked2).expect("create second runtime dir symlink");
  wait_until_changed(&events, &mut rx, &[&ctx], &[]).await;
  tokio::time::sleep(Duration::from_millis(80)).await;

  let (files_two, dirs_two) = watcher.collect_time_info_entries();
  assert!(has_entry(&dirs_two, &linked));
  assert!(!has_entry(&dirs_two, &linked2));
  assert!(matches!(
    entries_for(&files_two, &linked2).as_slice(),
    [TimeInfoEntry::Entry { .. }]
  ));

  events.clear();
  fs::remove_file(&linked).expect("unlink first runtime dir symlink");
  wait_until_changed(&events, &mut rx, &[&ctx], &[]).await;

  events.clear();
  fs::write(&deep_real, "v2").expect("edit deep.js after runtime handover");
  wait_until_changed(&events, &mut rx, &[&ctx], &[&linked2_deep]).await;

  watch_dirs(&watcher, &events, vec![], vec![ctx_i]).await;
  assert_eq!(symlink_scope_count(&watcher), 0);
  watcher.close().await.expect("close watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}
