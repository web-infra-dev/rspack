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

fn new_watcher(
  poll_interval: Option<u32>,
  ignored: FsWatcherIgnored,
) -> (FsWatcher, TestEvents, mpsc::UnboundedReceiver<()>) {
  let (events, rx) = TestEvents::with_notifier();
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      aggregate_timeout: Some(50),
      poll_interval,
    },
    ignored,
  );
  (watcher, events, rx)
}

fn empty_paths() -> std::vec::IntoIter<InternedPath> {
  Vec::new().into_iter()
}

fn has_entry(entries: &TimeInfoEntries, path: &Path) -> bool {
  entries.iter().any(|(name, _)| Path::new(name) == path)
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

/// Repro 293 (polling mode): atomically retargeting a waiting SymlinkScope symlink
/// to another directory with aged files must emit `ctx` and the new child file events.
#[tokio::test]
async fn polling_retarget_of_waiting_symlink_emits_aged_target_files() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let outside1 = root.join("outside1");
  let outside2 = root.join("outside2");
  let ctx = root.join("ctx");
  fs::create_dir(&outside1).expect("create outside1");
  fs::create_dir(&outside2).expect("create outside2");
  fs::create_dir(&ctx).expect("create ctx");
  write_with_past_mtime(&outside1.join("a.js"), "a0", 60);
  write_with_past_mtime(&outside2.join("b.js"), "b0", 60);

  let link1 = ctx.join("link1");
  let link2 = ctx.join("link2");
  symlink(&outside1, &link1).expect("symlink link1");
  symlink(&outside1, &link2).expect("symlink link2");

  let (watcher, events, mut rx) = new_watcher(Some(50), FsWatcherIgnored::None);
  let ctx_i = InternedPath::from(&ctx);
  watch_dirs(&watcher, &events, vec![ctx_i.clone()], vec![]).await;
  tokio::time::sleep(Duration::from_millis(120)).await;

  let (_, dir_entries) = watcher.collect_time_info_entries();
  let waiting = if has_entry(&dir_entries, &link1) {
    &link2
  } else {
    &link1
  };
  let waiting_b = waiting.join("b.js");

  let tmp_link = root.join("tmp_link");
  symlink(&outside2, &tmp_link).expect("create tmp symlink to outside2");
  events.clear();
  fs::rename(&tmp_link, waiting).expect("atomically retarget waiting symlink");

  wait_until_changed(&events, &mut rx, &[&ctx], &[&waiting_b]).await;

  let (files_after, dirs_after) = watcher.collect_time_info_entries();
  assert!(has_entry(&dirs_after, waiting));
  assert!(has_entry(&files_after, &waiting_b));

  watch_dirs(&watcher, &events, vec![], vec![ctx_i]).await;
  assert_eq!(symlink_scope_count(&watcher), 0);
  watcher.close().await.expect("close watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}

/// Repro 293 (directory swap): replacing a waiting SymlinkScope symlink with a real
/// directory containing aged files during `mv ctx ctx_old && mv ctx_new ctx` must emit
/// `ctx` and the new real directory's child file events.
#[tokio::test]
async fn swapping_waiting_symlink_with_aged_real_dir_emits_events() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let outside1 = root.join("outside1");
  let ctx = root.join("ctx");
  let ctx_old = root.join("ctx_old");
  let ctx_new = root.join("ctx_new");
  fs::create_dir(&outside1).expect("create outside1");
  fs::create_dir(&ctx).expect("create ctx");
  fs::create_dir(&ctx_new).expect("create ctx_new");
  write_with_past_mtime(&outside1.join("a.js"), "a0", 60);

  let link1 = ctx.join("link1");
  let link2 = ctx.join("link2");
  symlink(&outside1, &link1).expect("symlink link1");
  symlink(&outside1, &link2).expect("symlink link2");

  let (watcher, events, mut rx) = new_watcher(None, FsWatcherIgnored::None);
  let ctx_i = InternedPath::from(&ctx);
  watch_dirs(&watcher, &events, vec![ctx_i.clone()], vec![]).await;
  tokio::time::sleep(Duration::from_millis(80)).await;

  let (_, dir_entries) = watcher.collect_time_info_entries();
  let (owner_name, waiting_name) = if has_entry(&dir_entries, &link1) {
    ("link1", "link2")
  } else {
    ("link2", "link1")
  };

  symlink(&outside1, ctx_new.join(owner_name)).expect("keep owner symlink in ctx_new");
  let swapped_dir = ctx_new.join(waiting_name);
  fs::create_dir(&swapped_dir).expect("create real dir in ctx_new");
  write_with_past_mtime(&swapped_dir.join("aged.js"), "aged0", 60);

  let expected_file = ctx.join(waiting_name).join("aged.js");
  events.clear();
  fs::rename(&ctx, &ctx_old).expect("move ctx to ctx_old");
  fs::rename(&ctx_new, &ctx).expect("move ctx_new to ctx");

  wait_until_changed(&events, &mut rx, &[&ctx], &[&expected_file]).await;

  let (files_after, _) = watcher.collect_time_info_entries();
  assert!(has_entry(&files_after, &expected_file));

  watch_dirs(&watcher, &events, vec![], vec![ctx_i]).await;
  assert_eq!(symlink_scope_count(&watcher), 0);
  watcher.close().await.expect("close watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}

/// Repro 294: upgrading a directory from file-only watch (`ctx/keep.js`) to directory
/// watch (`ctx`) with nothing changed on disk must emit zero spurious events for untouched
/// aged files inside pre-existing directory symlinks (under both sync and async `ignored`).
#[tokio::test]
async fn upgrading_file_watched_dir_to_context_emits_no_spurious_symlink_events() {
  for use_async_ignored in [false, true] {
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
    write_with_past_mtime(&keep, "keep0", 60);
    write_with_past_mtime(&old_real, "old0", 60);
    let linked = ctx.join("linked");
    symlink(&outside, &linked).expect("symlink ctx/linked");

    let ignored = if use_async_ignored {
      FsWatcherIgnored::Function(Arc::new(|_| Box::pin(async { false })))
    } else {
      FsWatcherIgnored::None
    };
    let (watcher, events, mut rx) = new_watcher(None, ignored);
    let ctx_i = InternedPath::from(&ctx);
    let keep_i = InternedPath::from(&keep);

    watcher
      .watch(
        (vec![keep_i.clone()].into_iter(), empty_paths()),
        (empty_paths(), empty_paths()),
        (empty_paths(), empty_paths()),
        SystemTime::now(),
        Box::new(events.clone()),
        Box::new(events.clone()),
      )
      .await;
    tokio::time::sleep(Duration::from_millis(80)).await;

    events.clear();
    watch_dirs(&watcher, &events, vec![ctx_i.clone()], vec![]).await;
    tokio::time::sleep(Duration::from_millis(150)).await;

    let linked_old = linked.join("old.js");
    assert_eq!(
      events.snapshot(),
      (Vec::new(), Vec::new()),
      "upgrading file-watched dir to context must emit zero spurious events (async={use_async_ignored})"
    );

    let (files_after, dirs_after) = watcher.collect_time_info_entries();
    assert!(
      has_entry(&dirs_after, &linked),
      "ctx/linked should be followed after upgrade (async={use_async_ignored}): {dirs_after:?}"
    );
    assert!(
      has_entry(&files_after, &linked_old),
      "ctx/linked/old.js should be in snapshot after upgrade (async={use_async_ignored}): {files_after:?}"
    );

    fs::write(&old_real, "old1").expect("edit old.js after upgrade");
    wait_until_changed(&events, &mut rx, &[&ctx], &[&linked_old]).await;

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
}

/// Audit #1 & #2: a directory symlink whose physical target is ignored must be treated
/// as a plain file entry (never followed as a directory), both on initial scan and after
/// unwatch/rewatch of a pinned context.
#[tokio::test]
async fn ignored_directory_symlink_target_is_not_followed_on_scan_or_rewatch() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let ignored_target = root.join("ignored_outside");
  let ctx = root.join("ctx");
  fs::create_dir(&ignored_target).expect("create ignored_outside");
  fs::create_dir(&ctx).expect("create ctx");
  let keep = ctx.join("keep.js");
  let secret = ignored_target.join("secret.js");
  write_with_past_mtime(&keep, "keep0", 60);
  write_with_past_mtime(&secret, "secret0", 60);
  let linked = ctx.join("linked");
  symlink(&ignored_target, &linked).expect("symlink to ignored target");

  let (watcher, events, _rx) =
    new_watcher(None, FsWatcherIgnored::Path(ignored_target.to_string()));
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

  let linked_secret = linked.join("secret.js");
  let (files, dirs) = watcher.collect_time_info_entries();
  assert!(
    !has_entry(&dirs, &linked),
    "ignored dir symlink target must not be followed as a directory: {dirs:?}"
  );
  assert!(!has_entry(&files, &linked_secret));
  assert!(
    files
      .iter()
      .any(|(p, e)| Path::new(p) == linked && matches!(e, TimeInfoEntry::Entry { .. })),
    "unfollowed ignored dir symlink should be recorded as a file entry: {files:?}"
  );

  // Unwatch & rewatch pinned `ctx` -> `start_descending` must also respect `ignored`.
  watch_dirs(&watcher, &events, vec![], vec![ctx_i.clone()]).await;
  tokio::time::sleep(Duration::from_millis(80)).await;
  watch_dirs(&watcher, &events, vec![ctx_i.clone()], vec![]).await;
  tokio::time::sleep(Duration::from_millis(80)).await;

  let (files_after, dirs_after) = watcher.collect_time_info_entries();
  assert!(!has_entry(&dirs_after, &linked));
  assert!(!has_entry(&files_after, &linked_secret));

  events.clear();
  fs::write(&secret, "secret1").expect("edit file inside ignored target");
  tokio::time::sleep(Duration::from_millis(120)).await;
  assert_eq!(events.snapshot(), (Vec::new(), Vec::new()));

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

async fn wait_for_snapshot_files(watcher: &FsWatcher, paths: &[&Path]) {
  tokio::time::timeout(Duration::from_secs(5), async {
    loop {
      let (files, _) = watcher.collect_time_info_entries();
      if paths.iter().all(|path| has_entry(&files, path)) {
        break;
      }
      tokio::time::sleep(Duration::from_millis(10)).await;
    }
  })
  .await
  .expect("snapshot must include both watched paths or the parent marker");
}

#[tokio::test]
async fn adding_parent_keeps_both_explicit_child_contexts_notified() {
  check_explicit_child_contexts(false).await;
}

#[tokio::test]
async fn adding_parent_before_links_exist_keeps_both_explicit_child_contexts_notified() {
  check_explicit_child_contexts(true).await;
}

async fn check_explicit_child_contexts(link_after_parent: bool) {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let parent = root.join("parent");
  let a = parent.join("a");
  let b = parent.join("b");
  let shared = root.join("shared");
  fs::create_dir(&shared).expect("create shared");
  for child in [&a, &b] {
    fs::create_dir_all(child).expect("create child");
  }
  let link_children = || {
    for child in [&a, &b] {
      symlink(&shared, child.join("link")).expect("link shared");
    }
  };
  let target = shared.join("mod.js");
  let file_a = a.join("link/mod.js");
  let file_b = b.join("link/mod.js");
  let marker = parent.join("marker");
  write_with_past_mtime(&target, "before", 60);
  write_with_past_mtime(&marker, "", 60);

  let (watcher, events, mut rx) = new_watcher(None, FsWatcherIgnored::None);
  let a_id = InternedPath::from(&a);
  let b_id = InternedPath::from(&b);
  let parent_id = InternedPath::from(&parent);
  if !link_after_parent {
    link_children();
  }
  watch_dirs(&watcher, &events, vec![a_id.clone(), b_id.clone()], vec![]).await;
  if !link_after_parent {
    wait_for_snapshot_files(&watcher, &[&file_a, &file_b]).await;
  }

  watch_dirs(&watcher, &events, vec![parent_id.clone()], vec![]).await;
  wait_for_snapshot_files(&watcher, &[&marker]).await;
  if link_after_parent {
    link_children();
    wait_for_snapshot_files(&watcher, &[&file_a, &file_b]).await;
  }
  watcher.take_aggregated();
  events.clear();
  fs::write(&target, "after").expect("edit shared target");
  wait_until_changed(&events, &mut rx, &[&parent, &a, &b], &[&file_a, &file_b]).await;
  let (files, _) = watcher.collect_time_info_entries();
  assert!(
    has_entry(&files, &file_a) && has_entry(&files, &file_b),
    "{files:?}"
  );

  // Removing just one explicit root must leave the other one able to notify its parent.
  watch_dirs(&watcher, &events, vec![], vec![a_id]).await;
  events.clear();
  fs::write(&target, "retained").expect("edit after removing a");
  wait_until_changed(&events, &mut rx, &[&parent, &b], &[&file_b]).await;

  watch_dirs(&watcher, &events, vec![], vec![b_id]).await;
  let (files, _) = watcher.collect_time_info_entries();
  assert_ne!(has_entry(&files, &file_a), has_entry(&files, &file_b));
  watch_dirs(&watcher, &events, vec![], vec![parent_id]).await;
  assert_eq!(symlink_scope_count(&watcher), 0);
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn explicit_child_follows_target_already_owned_by_parent() {
  check_parent_and_child_links(false).await;
}

#[tokio::test]
async fn explicit_child_follows_runtime_link_created_after_parent_link() {
  check_parent_and_child_links(true).await;
}

async fn check_parent_and_child_links(runtime: bool) {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp.path().canonicalize().expect("root").assert_utf8();
  let parent = root.join("parent");
  let child = parent.join("a");
  let shared = root.join("shared");
  fs::create_dir_all(&child).expect("create child");
  fs::create_dir(&shared).expect("create shared");
  let target = shared.join("mod.js");
  write_with_past_mtime(&target, "before", 60);
  let parent_link = parent.join("link");
  let child_link = child.join("link");
  let parent_file = parent_link.join("mod.js");
  let child_file = child_link.join("mod.js");
  let parent_id = InternedPath::from(&parent);
  let child_id = InternedPath::from(&child);
  let (watcher, events, mut rx) = new_watcher(None, FsWatcherIgnored::None);

  if runtime {
    let marker = parent.join("marker");
    write_with_past_mtime(&marker, "", 60);
    watch_dirs(
      &watcher,
      &events,
      vec![parent_id.clone(), child_id.clone()],
      vec![],
    )
    .await;
    wait_for_snapshot_files(&watcher, &[&marker, &child]).await;
    symlink(&shared, &parent_link).expect("link parent");
    wait_for_snapshot_files(&watcher, &[&parent_file]).await;
    symlink(&shared, &child_link).expect("link child");
  } else {
    symlink(&shared, &parent_link).expect("link parent");
    symlink(&shared, &child_link).expect("link child");
    watch_dirs(&watcher, &events, vec![parent_id.clone()], vec![]).await;
    wait_for_snapshot_files(&watcher, &[&parent_file, &child_link]).await;
    assert!(!has_entry(
      &watcher.collect_time_info_entries().0,
      &child_file
    ));
    watch_dirs(&watcher, &events, vec![child_id.clone()], vec![]).await;
  }

  wait_for_snapshot_files(&watcher, &[&parent_file, &child_file]).await;
  watcher.take_aggregated();
  events.clear();
  fs::write(&target, "after").expect("edit shared");
  wait_until_changed(
    &events,
    &mut rx,
    &[&parent, &child],
    &[&parent_file, &child_file],
  )
  .await;

  watch_dirs(&watcher, &events, vec![], vec![child_id]).await;
  let (files, _) = watcher.collect_time_info_entries();
  assert_ne!(
    has_entry(&files, &parent_file),
    has_entry(&files, &child_file)
  );
  assert_eq!(symlink_scope_count(&watcher), 1);
  watch_dirs(&watcher, &events, vec![], vec![parent_id]).await;
  assert_eq!(symlink_scope_count(&watcher), 0);
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn explicit_child_promotes_waiting_sibling_alias() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp.path().canonicalize().expect("root").assert_utf8();
  let parent = root.join("parent");
  let shared = root.join("shared");
  let a = parent.join("a");
  let b = parent.join("b");
  fs::create_dir(&shared).expect("create shared");
  let target = shared.join("mod.js");
  write_with_past_mtime(&target, "before", 60);
  for child in [&a, &b] {
    fs::create_dir_all(child).expect("create child");
    symlink(&shared, child.join("link")).expect("link shared");
  }
  let link_a = a.join("link");
  let link_b = b.join("link");
  let file_a = link_a.join("mod.js");
  let file_b = link_b.join("mod.js");
  let ignored = FsWatcherIgnored::Function(Arc::new(|_| Box::pin(async { false })));
  let (watcher, events, mut rx) = new_watcher(None, ignored);
  let parent_id = InternedPath::from(&parent);
  watch_dirs(&watcher, &events, vec![parent_id.clone()], vec![]).await;
  wait_for_snapshot_files(&watcher, &[&link_a, &link_b]).await;
  let (_, dirs) = watcher.collect_time_info_entries();
  assert_ne!(has_entry(&dirs, &link_a), has_entry(&dirs, &link_b));
  let waiter = if has_entry(&dirs, &link_a) { &b } else { &a };
  let waiter_id = InternedPath::from(waiter);
  watch_dirs(&watcher, &events, vec![waiter_id.clone()], vec![]).await;
  wait_for_snapshot_files(&watcher, &[&file_a, &file_b]).await;
  watcher.take_aggregated();
  events.clear();
  fs::write(&target, "after").expect("edit shared");
  wait_until_changed(&events, &mut rx, &[&parent, waiter], &[&file_a, &file_b]).await;

  watch_dirs(&watcher, &events, vec![], vec![parent_id, waiter_id]).await;
  assert_eq!(symlink_scope_count(&watcher), 0);
  watcher.close().await.expect("close watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}

#[tokio::test]
async fn pinned_file_keeps_one_timestamp_for_waiting_directory_link() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp.path().canonicalize().expect("root").assert_utf8();
  let ctx = root.join("ctx");
  let shared = root.join("shared");
  fs::create_dir(&ctx).expect("create ctx");
  fs::create_dir(&shared).expect("create shared");
  let keep = ctx.join("keep.js");
  write_with_past_mtime(&keep, "", 60);
  let a = ctx.join("a");
  let b = ctx.join("b");
  symlink(&shared, &a).expect("link a");
  symlink(&shared, &b).expect("link b");
  let (watcher, events, _rx) = new_watcher(None, FsWatcherIgnored::None);
  let ctx_id = InternedPath::from(&ctx);
  watcher
    .watch(
      (vec![InternedPath::from(&keep)].into_iter(), empty_paths()),
      (vec![ctx_id.clone()].into_iter(), empty_paths()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;
  wait_for_snapshot_files(&watcher, &[&a, &b, &keep]).await;
  let (_, dirs) = watcher.collect_time_info_entries();
  assert_ne!(has_entry(&dirs, &a), has_entry(&dirs, &b));
  let (owner, waiter) = if has_entry(&dirs, &a) {
    (&a, &b)
  } else {
    (&b, &a)
  };

  watch_dirs(&watcher, &events, vec![], vec![ctx_id]).await;
  let (files, _) = watcher.collect_time_info_entries();
  let entries = |path: &Path| {
    files
      .iter()
      .filter(|(p, _)| Path::new(p) == path)
      .map(|(_, e)| e)
      .collect::<Vec<_>>()
  };
  assert!(
    matches!(entries(waiter).as_slice(), [TimeInfoEntry::Entry { .. }]),
    "{files:?}"
  );
  assert!(
    matches!(
      entries(owner).as_slice(),
      [TimeInfoEntry::ExistenceOnlyTimeEntry]
    ),
    "{files:?}"
  );
  assert_eq!(symlink_scope_count(&watcher), 0);
  watcher.close().await.expect("close watcher");
}
