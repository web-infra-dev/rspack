use std::{
  fs,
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
struct PollRecorder {
  changed: Arc<Mutex<Vec<String>>>,
  deleted: Arc<Mutex<Vec<String>>>,
  raw_changed: Arc<Mutex<Vec<String>>>,
  raw_removed: Arc<Mutex<Vec<String>>>,
  notify_tx: Option<mpsc::UnboundedSender<()>>,
}

impl PollRecorder {
  fn with_notifier() -> (Self, mpsc::UnboundedReceiver<()>) {
    let (tx, rx) = mpsc::unbounded_channel();
    (
      Self {
        changed: Arc::new(Mutex::new(Vec::new())),
        deleted: Arc::new(Mutex::new(Vec::new())),
        raw_changed: Arc::new(Mutex::new(Vec::new())),
        raw_removed: Arc::new(Mutex::new(Vec::new())),
        notify_tx: Some(tx),
      },
      rx,
    )
  }

  fn clear(&self) {
    self.changed.lock().expect("lock changed").clear();
    self.deleted.lock().expect("lock deleted").clear();
    self.raw_changed.lock().expect("lock raw_changed").clear();
    self.raw_removed.lock().expect("lock raw_removed").clear();
  }

  fn contains(list: &Mutex<Vec<String>>, path: &Path) -> bool {
    list
      .lock()
      .expect("lock events")
      .iter()
      .any(|item| Path::new(item) == path)
  }

  fn has_changed(&self, path: &Path) -> bool {
    Self::contains(&self.changed, path)
  }

  fn has_deleted(&self, path: &Path) -> bool {
    Self::contains(&self.deleted, path)
  }

  fn has_raw_changed(&self, path: &Path) -> bool {
    Self::contains(&self.raw_changed, path)
  }

  fn has_raw_removed(&self, path: &Path) -> bool {
    Self::contains(&self.raw_removed, path)
  }
}

impl EventAggregateHandler for PollRecorder {
  fn on_event_handle(&self, changed: FxHashSet<String>, deleted: FxHashSet<String>) {
    self.changed.lock().expect("lock changed").extend(changed);
    self.deleted.lock().expect("lock deleted").extend(deleted);
    if let Some(tx) = &self.notify_tx {
      let _ = tx.send(());
    }
  }
}

impl EventHandler for PollRecorder {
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

  fn on_delete(&self, file: String) -> rspack_error::Result<()> {
    self
      .raw_removed
      .lock()
      .expect("lock raw_removed")
      .push(file);
    if let Some(tx) = &self.notify_tx {
      let _ = tx.send(());
    }
    Ok(())
  }
}

fn empty_paths() -> std::vec::IntoIter<InternedPath> {
  Vec::new().into_iter()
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

fn new_poll_watcher(
  follow_symlinks: bool,
) -> (FsWatcher, PollRecorder, mpsc::UnboundedReceiver<()>) {
  let (events, rx) = PollRecorder::with_notifier();
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks,
      poll_interval: Some(50),
      aggregate_timeout: Some(30),
    },
    FsWatcherIgnored::None,
  );
  (watcher, events, rx)
}

async fn wait_until(rx: &mut mpsc::UnboundedReceiver<()>, mut cond: impl FnMut() -> bool) {
  let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  loop {
    if cond() {
      return;
    }
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    assert!(!remaining.is_zero(), "timed out waiting for poll condition");
    let _ = tokio::time::timeout(remaining.min(Duration::from_millis(50)), rx.recv()).await;
  }
}

fn find_entry(entries: &TimeInfoEntries, path: &Path) -> Option<TimeInfoEntry> {
  entries
    .iter()
    .find(|(name, _)| Path::new(name) == path)
    .map(|(_, entry)| entry.clone())
}

#[tokio::test]
async fn poll_detects_file_create_modify_and_remove() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let dir = root.join("src");
  fs::create_dir(&dir).expect("create src");
  let existing = dir.join("existing.js");
  write_with_past_mtime(&existing, "v0", 5);

  let (watcher, events, mut rx) = new_poll_watcher(false);
  let dir_interned = InternedPath::from(&dir);
  let existing_interned = InternedPath::from(&existing);
  watcher
    .watch(
      (vec![existing_interned.clone()].into_iter(), empty_paths()),
      (vec![dir_interned.clone()].into_iter(), empty_paths()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;

  tokio::time::sleep(Duration::from_millis(80)).await;
  events.clear();
  let created = dir.join("created.js");
  write_with_past_mtime(&created, "new", 2);
  wait_until(&mut rx, || {
    events.has_changed(&dir) && events.has_raw_changed(&created)
  })
  .await;

  tokio::time::sleep(Duration::from_millis(80)).await;
  events.clear();
  fs::write(&existing, "v1").expect("modify existing");
  wait_until(&mut rx, || events.has_changed(&existing)).await;

  tokio::time::sleep(Duration::from_millis(80)).await;
  events.clear();
  fs::remove_file(&existing).expect("remove existing");
  wait_until(&mut rx, || {
    events.has_deleted(&existing) && events.has_raw_removed(&existing)
  })
  .await;

  watcher
    .watch(
      (empty_paths(), vec![existing_interned].into_iter()),
      (empty_paths(), vec![dir_interned].into_iter()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;
  watcher.close().await.expect("close poll watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}

#[tokio::test]
async fn poll_recovers_absent_directory_and_nested_file() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let target = root.join("missing_dir/nested/app.js");
  let target_interned = InternedPath::from(&target);

  let (watcher, events, mut rx) = new_poll_watcher(false);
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
  fs::create_dir_all(target.parent().expect("parent")).expect("create missing_dir/nested");
  write_with_past_mtime(&target, "v1", 2);
  wait_until(&mut rx, || events.has_changed(&target)).await;

  tokio::time::sleep(Duration::from_millis(80)).await;
  events.clear();
  fs::write(&target, "v2").expect("edit recovered file");
  wait_until(&mut rx, || events.has_changed(&target)).await;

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
  watcher.close().await.expect("close poll watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}

#[tokio::test]
async fn poll_detects_watched_directory_removal_and_recreation() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let watched_dir = root.join("watched_dir");
  fs::create_dir(&watched_dir).expect("create watched_dir");
  let sub_file = watched_dir.join("sub.js");
  write_with_past_mtime(&sub_file, "v0", 5);

  let (watcher, events, mut rx) = new_poll_watcher(false);
  let dir_interned = InternedPath::from(&watched_dir);
  watcher
    .watch(
      (empty_paths(), empty_paths()),
      (vec![dir_interned.clone()].into_iter(), empty_paths()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;

  tokio::time::sleep(Duration::from_millis(80)).await;
  fs::remove_dir_all(&watched_dir).expect("remove watched_dir");
  wait_until(&mut rx, || {
    let (_, dirs) = watcher.collect_time_info_entries();
    find_entry(&dirs, &watched_dir) == Some(TimeInfoEntry::Null)
  })
  .await;

  events.clear();
  fs::create_dir(&watched_dir).expect("recreate watched_dir");
  let new_file = watched_dir.join("new.js");
  write_with_past_mtime(&new_file, "v1", 2);
  wait_until(&mut rx, || {
    events.has_changed(&watched_dir) && {
      let (_, dirs) = watcher.collect_time_info_entries();
      matches!(
        find_entry(&dirs, &watched_dir),
        Some(TimeInfoEntry::OnlySafeTimeEntry { .. })
      )
    }
  })
  .await;

  watcher
    .watch(
      (empty_paths(), empty_paths()),
      (empty_paths(), vec![dir_interned].into_iter()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;
  watcher.close().await.expect("close poll watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn poll_follows_symlinked_directory_and_file() {
  use std::os::unix::fs::symlink;

  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let real_dir = root.join("real_dir");
  fs::create_dir(&real_dir).expect("create real_dir");
  let real_file = real_dir.join("item.js");
  write_with_past_mtime(&real_file, "v0", 5);

  let link_dir = root.join("link_dir");
  let link_file = root.join("link_file.js");
  symlink(&real_dir, &link_dir).expect("symlink dir");
  symlink(&real_file, &link_file).expect("symlink file");

  let (watcher, events, mut rx) = new_poll_watcher(true);
  let link_dir_interned = InternedPath::from(&link_dir);
  let link_file_interned = InternedPath::from(&link_file);
  watcher
    .watch(
      (vec![link_file_interned.clone()].into_iter(), empty_paths()),
      (vec![link_dir_interned.clone()].into_iter(), empty_paths()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;

  tokio::time::sleep(Duration::from_millis(80)).await;
  events.clear();
  fs::write(&real_file, "v1").expect("edit symlink target file");
  wait_until(&mut rx, || {
    events.has_changed(&link_dir) && events.has_changed(&link_file)
  })
  .await;

  watcher
    .watch(
      (empty_paths(), vec![link_file_interned].into_iter()),
      (empty_paths(), vec![link_dir_interned].into_iter()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;
  watcher.close().await.expect("close poll watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}

#[tokio::test]
async fn poll_aged_missing_directory_tracks_only_existence_transitions() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let dir = root.join("src");
  fs::create_dir(&dir).expect("create src");

  let (watcher, events, mut rx) = new_poll_watcher(false);
  let dir_interned = InternedPath::from(&dir);
  let start_time = SystemTime::now() + Duration::from_secs(5);
  watcher
    .watch(
      (empty_paths(), empty_paths()),
      (empty_paths(), empty_paths()),
      (vec![dir_interned.clone()].into_iter(), empty_paths()),
      start_time,
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;

  tokio::time::sleep(Duration::from_millis(250)).await;
  assert!(
    !events.has_changed(&dir) && !events.has_raw_changed(&dir),
    "poll scans must not report an unchanged pre-existing directory registered as missing"
  );

  fs::write(dir.join("inner.js"), "v1").expect("write inner file");
  tokio::time::sleep(Duration::from_millis(200)).await;
  assert!(
    !events.has_changed(&dir) && !events.has_raw_changed(&dir),
    "writing inside a missing-registered directory must not trigger poll change events"
  );

  fs::remove_dir_all(&dir).expect("remove src");
  wait_until(&mut rx, || {
    events.has_deleted(&dir) && events.has_raw_removed(&dir)
  })
  .await;

  events.clear();
  fs::create_dir(&dir).expect("recreate src");
  wait_until(&mut rx, || {
    events.has_changed(&dir) && events.has_raw_changed(&dir)
  })
  .await;

  watcher
    .watch(
      (empty_paths(), empty_paths()),
      (empty_paths(), empty_paths()),
      (empty_paths(), vec![dir_interned].into_iter()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;
  watcher.close().await.expect("close poll watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}

#[tokio::test]
async fn poll_fresh_missing_directory_notifies_once_without_repeating() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let dir = root.join("fresh_src");
  fs::create_dir(&dir).expect("create fresh_src");

  let (watcher, events, mut rx) = new_poll_watcher(false);
  let dir_interned = InternedPath::from(&dir);
  watcher
    .watch(
      (empty_paths(), empty_paths()),
      (empty_paths(), empty_paths()),
      (vec![dir_interned.clone()].into_iter(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;

  wait_until(&mut rx, || events.has_changed(&dir)).await;
  events.clear();

  tokio::time::sleep(Duration::from_millis(250)).await;
  assert!(
    !events.has_changed(&dir) && !events.has_raw_changed(&dir),
    "fresh missing directory must not keep firing on subsequent poll ticks"
  );

  watcher
    .watch(
      (empty_paths(), empty_paths()),
      (empty_paths(), empty_paths()),
      (empty_paths(), vec![dir_interned].into_iter()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;
  watcher.close().await.expect("close poll watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}

#[tokio::test]
async fn poll_min_heap_schedules_many_directories_and_cancels_unwatched() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();

  let mut dirs = Vec::new();
  let mut files = Vec::new();
  for i in 0..32 {
    let dir = root.join(format!("dir_{i:02}"));
    fs::create_dir(&dir).expect("create dir");
    let file = dir.join("entry.js");
    write_with_past_mtime(&file, "v0", 5);
    dirs.push(dir);
    files.push(file);
  }

  let (watcher, events, mut rx) = new_poll_watcher(false);
  let all_dir_interned: Vec<InternedPath> = dirs.iter().map(InternedPath::from).collect();
  watcher
    .watch(
      (empty_paths(), empty_paths()),
      (all_dir_interned.clone().into_iter(), empty_paths()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;

  tokio::time::sleep(Duration::from_millis(120)).await;
  let (unwatched_dirs, kept_dirs) = all_dir_interned.split_at(16);
  watcher
    .watch(
      (empty_paths(), empty_paths()),
      (empty_paths(), unwatched_dirs.iter().cloned()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;

  tokio::time::sleep(Duration::from_millis(100)).await;
  events.clear();

  fs::write(&files[0], "unwatched-v1").expect("write unwatched file");
  fs::write(&files[16], "kept-16-v1").expect("write kept 16");
  fs::write(&files[24], "kept-24-v1").expect("write kept 24");
  fs::write(&files[31], "kept-31-v1").expect("write kept 31");

  wait_until(&mut rx, || {
    events.has_changed(&dirs[16]) && events.has_changed(&dirs[24]) && events.has_changed(&dirs[31])
  })
  .await;
  assert!(
    !events.has_changed(&dirs[0]) && !events.has_raw_changed(&files[0]),
    "unwatched directory must not receive poll ticks after cancel"
  );

  watcher
    .watch(
      (empty_paths(), empty_paths()),
      (empty_paths(), kept_dirs.iter().cloned()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;
  watcher.close().await.expect("close poll watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}

#[cfg(unix)]
#[tokio::test]
async fn poll_recovers_after_directory_loses_and_regains_read_permission() {
  use std::os::unix::fs::PermissionsExt;

  struct RestorePermissionsOnDrop(rspack_paths::Utf8PathBuf, u32);
  impl Drop for RestorePermissionsOnDrop {
    fn drop(&mut self) {
      let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(self.1));
    }
  }

  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();

  let probe = root.join("probe");
  fs::create_dir(&probe).expect("create probe dir");
  let _restore_probe = RestorePermissionsOnDrop(probe.clone(), 0o700);
  fs::set_permissions(&probe, fs::Permissions::from_mode(0o111)).expect("chmod probe 0o111");
  if fs::read_dir(&probe).is_ok() {
    // Running as root ignores 0o111 read restrictions.
    return;
  }

  let dir = root.join("src");
  fs::create_dir(&dir).expect("create src");
  let entry = dir.join("entry.js");
  write_with_past_mtime(&entry, "v0", 5);
  let _restore_dir = RestorePermissionsOnDrop(dir.clone(), 0o700);

  let (watcher, events, mut rx) = new_poll_watcher(false);
  let entry_interned = InternedPath::from(&entry);
  watcher
    .watch(
      (vec![entry_interned.clone()].into_iter(), empty_paths()),
      (empty_paths(), empty_paths()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;

  tokio::time::sleep(Duration::from_millis(100)).await;
  events.clear();

  fs::set_permissions(&dir, fs::Permissions::from_mode(0o111)).expect("chmod src 0o111");
  wait_until(&mut rx, || events.has_raw_removed(&entry)).await;

  events.clear();
  fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("chmod src 0o700");
  wait_until(&mut rx, || events.has_changed(&entry)).await;

  tokio::time::sleep(Duration::from_millis(100)).await;
  events.clear();
  fs::write(&entry, "v1").expect("modify entry.js after permission restore");
  wait_until(&mut rx, || {
    events.has_changed(&entry) && events.has_raw_changed(&entry)
  })
  .await;

  watcher
    .watch(
      (empty_paths(), vec![entry_interned].into_iter()),
      (empty_paths(), empty_paths()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;
  watcher.close().await.expect("close poll watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}

#[tokio::test]
async fn poll_unwatching_file_while_retaining_missing_does_not_emit_spurious_change() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let file = root.join("shared.js");
  write_with_past_mtime(&file, "v0", 5);

  let (watcher, events, mut rx) = new_poll_watcher(false);
  let file_interned = InternedPath::from(&file);
  watcher
    .watch(
      (vec![file_interned.clone()].into_iter(), empty_paths()),
      (empty_paths(), empty_paths()),
      (vec![file_interned.clone()].into_iter(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;

  tokio::time::sleep(Duration::from_millis(80)).await;
  events.clear();

  watcher
    .watch(
      (empty_paths(), vec![file_interned.clone()].into_iter()),
      (empty_paths(), empty_paths()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;

  tokio::time::sleep(Duration::from_millis(250)).await;
  assert!(
    !events.has_changed(&file) && !events.has_raw_changed(&file),
    "unwatching files while retaining missing must not trigger spurious poll changes"
  );

  fs::write(&file, "v1").expect("modify shared.js");
  wait_until(&mut rx, || {
    events.has_changed(&file) && events.has_raw_changed(&file)
  })
  .await;

  watcher
    .watch(
      (empty_paths(), empty_paths()),
      (empty_paths(), empty_paths()),
      (empty_paths(), vec![file_interned].into_iter()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;
  watcher.close().await.expect("close poll watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}

#[cfg(unix)]
#[tokio::test]
async fn poll_recovers_slow_unreadable_directory_without_livelock() {
  use std::{
    os::unix::fs::PermissionsExt,
    sync::atomic::{AtomicBool, Ordering},
  };

  struct RestorePermissionsOnDrop(rspack_paths::Utf8PathBuf, u32);
  impl Drop for RestorePermissionsOnDrop {
    fn drop(&mut self) {
      let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(self.1));
    }
  }

  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();

  let probe = root.join("probe");
  fs::create_dir(&probe).expect("create probe dir");
  let _restore_probe = RestorePermissionsOnDrop(probe.clone(), 0o700);
  fs::set_permissions(&probe, fs::Permissions::from_mode(0o111)).expect("chmod probe 0o111");
  if fs::read_dir(&probe).is_ok() {
    return;
  }

  let dir = root.join("src");
  fs::create_dir(&dir).expect("create src");
  let entry = dir.join("entry.js");
  let sibling = dir.join("sibling.js");
  write_with_past_mtime(&entry, "v0", 5);
  write_with_past_mtime(&sibling, "sib", 5);
  let _restore_dir = RestorePermissionsOnDrop(dir.clone(), 0o700);

  let delay_enabled = Arc::new(AtomicBool::new(false));
  let sibling_str = sibling.as_str().to_owned();
  let delay_flag = Arc::clone(&delay_enabled);
  let ignored = FsWatcherIgnored::Function(Arc::new(move |path| {
    let should_delay = delay_flag.load(Ordering::Acquire) && path == sibling_str;
    Box::pin(async move {
      if should_delay {
        tokio::time::sleep(Duration::from_millis(150)).await;
      }
      false
    })
  }));

  let (events, mut rx) = PollRecorder::with_notifier();
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: false,
      poll_interval: Some(50),
      aggregate_timeout: Some(30),
    },
    ignored,
  );
  let entry_interned = InternedPath::from(&entry);
  watcher
    .watch(
      (vec![entry_interned.clone()].into_iter(), empty_paths()),
      (empty_paths(), empty_paths()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;

  tokio::time::sleep(Duration::from_millis(100)).await;
  events.clear();

  fs::set_permissions(&dir, fs::Permissions::from_mode(0o111)).expect("chmod src 0o111");
  wait_until(&mut rx, || events.has_raw_removed(&entry)).await;

  // Enable a 150ms scan delay (3x poll_interval) while restoring permissions so
  // parent poll ticks arrive repeatedly before the recovery scan finishes.
  delay_enabled.store(true, Ordering::Release);
  events.clear();
  fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("chmod src 0o700");
  wait_until(&mut rx, || events.has_changed(&entry)).await;

  events.clear();
  fs::write(&entry, "v1").expect("modify entry.js while slow scan delay is active");
  wait_until(&mut rx, || {
    events.has_changed(&entry) && events.has_raw_changed(&entry)
  })
  .await;

  delay_enabled.store(false, Ordering::Release);
  watcher
    .watch(
      (empty_paths(), vec![entry_interned].into_iter()),
      (empty_paths(), empty_paths()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;
  watcher.close().await.expect("close poll watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}

#[tokio::test]
async fn poll_reports_removed_new_dependency_registered_during_active_scan() {
  use std::sync::atomic::{AtomicBool, Ordering};

  use tokio::sync::Notify;

  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let dir = root.join("src");
  fs::create_dir(&dir).expect("create src");
  let marker = dir.join("marker.js");
  let sibling = dir.join("sibling.js");
  let theme = dir.join("theme.js");
  write_with_past_mtime(&marker, "m0", 5);
  write_with_past_mtime(&sibling, "s0", 5);

  let hold_next_scan = Arc::new(AtomicBool::new(false));
  let scan_entered = Arc::new(Notify::new());
  let release_scan = Arc::new(Notify::new());
  let sibling_str = sibling.as_str().to_owned();
  let hold_flag = Arc::clone(&hold_next_scan);
  let entered_notify = Arc::clone(&scan_entered);
  let release_notify = Arc::clone(&release_scan);

  let ignored = FsWatcherIgnored::Function(Arc::new(move |path| {
    let pause = path == sibling_str && hold_flag.swap(false, Ordering::AcqRel);
    let entered = Arc::clone(&entered_notify);
    let release = Arc::clone(&release_notify);
    Box::pin(async move {
      if pause {
        entered.notify_one();
        release.notified().await;
      }
      false
    })
  }));

  let (events, mut rx) = PollRecorder::with_notifier();
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: false,
      poll_interval: Some(50),
      aggregate_timeout: Some(20),
    },
    ignored,
  );
  let marker_interned = InternedPath::from(&marker);
  let theme_interned = InternedPath::from(&theme);
  watcher
    .watch(
      (vec![marker_interned.clone()].into_iter(), empty_paths()),
      (empty_paths(), empty_paths()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;

  tokio::time::sleep(Duration::from_millis(80)).await;
  let build_start = SystemTime::now();
  watcher.pause().expect("pause watcher");

  // Create and delete theme.js across poll ticks so src records its removal in removed_times.
  fs::write(&theme, "v1").expect("create theme.js");
  tokio::time::sleep(Duration::from_millis(120)).await;
  fs::remove_file(&theme).expect("remove theme.js");
  tokio::time::sleep(Duration::from_millis(120)).await;

  // Pause an active incremental scan of src and register theme.js mid-scan.
  hold_next_scan.store(true, Ordering::Release);
  tokio::time::timeout(Duration::from_secs(5), scan_entered.notified())
    .await
    .expect("incremental scan enters ignored pause");

  events.clear();
  watcher
    .watch(
      (vec![theme_interned.clone()].into_iter(), empty_paths()),
      (empty_paths(), empty_paths()),
      (empty_paths(), empty_paths()),
      build_start,
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;

  release_scan.notify_one();
  wait_until(&mut rx, || {
    events.has_deleted(&theme) && events.has_raw_removed(&theme)
  })
  .await;

  events.clear();
  fs::write(&theme, "v2").expect("recreate theme.js");
  wait_until(&mut rx, || {
    events.has_changed(&theme) && events.has_raw_changed(&theme)
  })
  .await;

  watcher
    .watch(
      (
        empty_paths(),
        vec![marker_interned, theme_interned].into_iter(),
      ),
      (empty_paths(), empty_paths()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;
  watcher.close().await.expect("close poll watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}

#[tokio::test]
async fn poll_reports_new_dependency_created_and_deleted_between_polls() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let dir = root.join("src");
  fs::create_dir(&dir).expect("create src");
  let marker = dir.join("marker.js");
  let theme = dir.join("theme.js");
  write_with_past_mtime(&marker, "m0", 5);

  let (watcher, events, mut rx) = new_poll_watcher(false);
  let marker_interned = InternedPath::from(&marker);
  let theme_interned = InternedPath::from(&theme);
  watcher
    .watch(
      (vec![marker_interned.clone()].into_iter(), empty_paths()),
      (empty_paths(), empty_paths()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;

  tokio::time::sleep(Duration::from_millis(80)).await;
  let build_start = SystemTime::now();
  watcher.pause().expect("pause watcher");

  // Create, read, and delete theme.js immediately between poll ticks so no scan sees it exist.
  fs::write(&theme, "v1").expect("create theme.js");
  let _ = fs::read_to_string(&theme).expect("read theme.js");
  fs::remove_file(&theme).expect("remove theme.js");

  // Allow at least one incremental poll scan after build_start to refresh last_scan_finished_at.
  tokio::time::sleep(Duration::from_millis(120)).await;

  events.clear();
  watcher
    .watch(
      (vec![theme_interned.clone()].into_iter(), empty_paths()),
      (empty_paths(), empty_paths()),
      (empty_paths(), empty_paths()),
      build_start,
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;

  wait_until(&mut rx, || {
    events.has_deleted(&theme) && events.has_raw_removed(&theme)
  })
  .await;

  events.clear();
  fs::write(&theme, "v2").expect("recreate theme.js");
  wait_until(&mut rx, || {
    events.has_changed(&theme) && events.has_raw_changed(&theme)
  })
  .await;

  watcher
    .watch(
      (
        empty_paths(),
        vec![marker_interned, theme_interned].into_iter(),
      ),
      (empty_paths(), empty_paths()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;
  watcher.close().await.expect("close poll watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}

#[tokio::test]
async fn poll_moving_newly_created_file_from_missing_to_files_emits_only_change() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let dir = root.join("src");
  fs::create_dir(&dir).expect("create src");
  let marker = dir.join("marker.js");
  let theme = dir.join("theme.js");
  write_with_past_mtime(&marker, "m0", 5);

  let (events, mut rx) = PollRecorder::with_notifier();
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: false,
      poll_interval: Some(250),
      aggregate_timeout: Some(30),
    },
    FsWatcherIgnored::None,
  );
  let marker_interned = InternedPath::from(&marker);
  let theme_interned = InternedPath::from(&theme);
  watcher
    .watch(
      (vec![marker_interned.clone()].into_iter(), empty_paths()),
      (empty_paths(), empty_paths()),
      (vec![theme_interned.clone()].into_iter(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;

  let build_start = SystemTime::now();
  watcher.pause().expect("pause watcher");

  // Wait for an incremental poll scan after build_start while theme.js is still absent,
  // advancing last_scan_finished_at >= build_start.
  tokio::time::sleep(Duration::from_millis(320)).await;

  // Generate and read theme.js, then move it from missing to files before the next poll scan.
  fs::write(&theme, "export const theme = 'dark';").expect("create theme.js");
  let _ = fs::read_to_string(&theme).expect("read theme.js");

  events.clear();
  watcher
    .watch(
      (vec![theme_interned.clone()].into_iter(), empty_paths()),
      (empty_paths(), empty_paths()),
      (empty_paths(), vec![theme_interned.clone()].into_iter()),
      build_start,
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;

  wait_until(&mut rx, || {
    events.has_changed(&theme) && events.has_raw_changed(&theme)
  })
  .await;
  assert!(
    !events.has_deleted(&theme) && !events.has_raw_removed(&theme),
    "moving a newly created file from missing to files must not emit a premature remove"
  );

  watcher
    .watch(
      (
        empty_paths(),
        vec![marker_interned, theme_interned].into_iter(),
      ),
      (empty_paths(), empty_paths()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;
  watcher.close().await.expect("close poll watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}

#[cfg(unix)]
#[tokio::test]
async fn poll_moving_newly_created_file_from_missing_to_files_with_unsearchable_parent_emits_only_change()
 {
  use std::os::unix::fs::PermissionsExt;

  struct RestorePermissionsOnDrop(rspack_paths::Utf8PathBuf, u32);
  impl Drop for RestorePermissionsOnDrop {
    fn drop(&mut self) {
      let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(self.1));
    }
  }

  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();

  let probe_dir = root.join("probe");
  fs::create_dir(&probe_dir).expect("create probe dir");
  let probe_file = probe_dir.join("file.js");
  fs::write(&probe_file, "ok").expect("create probe file");
  let _restore_probe = RestorePermissionsOnDrop(probe_dir.clone(), 0o700);
  fs::set_permissions(&probe_dir, fs::Permissions::from_mode(0o600)).expect("chmod probe 0o600");
  if fs::symlink_metadata(&probe_file).is_ok() {
    // Running as root ignores 0o600 directory search restrictions.
    return;
  }

  let dir = root.join("src");
  fs::create_dir(&dir).expect("create src");
  let marker = dir.join("marker.js");
  let theme = dir.join("theme.js");
  write_with_past_mtime(&marker, "m0", 5);
  let _restore_dir = RestorePermissionsOnDrop(dir.clone(), 0o700);

  let (events, mut rx) = PollRecorder::with_notifier();
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: false,
      poll_interval: Some(250),
      aggregate_timeout: Some(30),
    },
    FsWatcherIgnored::None,
  );
  let marker_interned = InternedPath::from(&marker);
  let theme_interned = InternedPath::from(&theme);
  watcher
    .watch(
      (vec![marker_interned.clone()].into_iter(), empty_paths()),
      (empty_paths(), empty_paths()),
      (vec![theme_interned.clone()].into_iter(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;

  let build_start = SystemTime::now();
  watcher.pause().expect("pause watcher");

  // Wait for an incremental poll scan after build_start while theme.js is still absent.
  tokio::time::sleep(Duration::from_millis(320)).await;

  fs::write(&theme, "export const theme = 'dark';").expect("create theme.js");
  let _ = fs::read_to_string(&theme).expect("read theme.js");

  // Temporarily strip execute bit on parent dir so symlink_metadata fails with EACCES during attach.
  fs::set_permissions(&dir, fs::Permissions::from_mode(0o600)).expect("chmod src 0o600");
  events.clear();
  watcher
    .watch(
      (vec![theme_interned.clone()].into_iter(), empty_paths()),
      (empty_paths(), empty_paths()),
      (empty_paths(), vec![theme_interned.clone()].into_iter()),
      build_start,
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;
  fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("restore src 0o700");

  wait_until(&mut rx, || {
    events.has_changed(&theme) && events.has_raw_changed(&theme)
  })
  .await;
  assert!(
    !events.has_deleted(&theme) && !events.has_raw_removed(&theme),
    "permission error during attach must not emit a premature remove"
  );

  // Subsequent genuine removal must still be reported.
  events.clear();
  fs::remove_file(&theme).expect("remove theme.js");
  wait_until(&mut rx, || {
    events.has_deleted(&theme) && events.has_raw_removed(&theme)
  })
  .await;

  watcher
    .watch(
      (
        empty_paths(),
        vec![marker_interned, theme_interned].into_iter(),
      ),
      (empty_paths(), empty_paths()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;
  watcher.close().await.expect("close poll watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}

#[cfg(unix)]
#[tokio::test]
async fn poll_deferred_missing_check_with_unsearchable_parent_does_not_emit_remove() {
  use std::{
    os::unix::fs::PermissionsExt,
    sync::atomic::{AtomicBool, Ordering},
  };

  use tokio::sync::Notify;

  struct RestorePermissionsOnDrop(rspack_paths::Utf8PathBuf, u32);
  impl Drop for RestorePermissionsOnDrop {
    fn drop(&mut self) {
      let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(self.1));
    }
  }

  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();

  let probe_dir = root.join("probe");
  fs::create_dir(&probe_dir).expect("create probe dir");
  let probe_file = probe_dir.join("file.js");
  fs::write(&probe_file, "ok").expect("create probe file");
  let _restore_probe = RestorePermissionsOnDrop(probe_dir.clone(), 0o700);
  fs::set_permissions(&probe_dir, fs::Permissions::from_mode(0o600)).expect("chmod probe 0o600");
  if fs::symlink_metadata(&probe_file).is_ok() {
    // Running as root ignores 0o600 directory search restrictions.
    return;
  }

  let dir = root.join("src");
  fs::create_dir(&dir).expect("create src");
  let marker = dir.join("marker.js");
  let sibling = dir.join("sibling.js");
  let theme = dir.join("theme.js");
  write_with_past_mtime(&marker, "m0", 5);
  write_with_past_mtime(&sibling, "s0", 5);
  let _restore_dir = RestorePermissionsOnDrop(dir.clone(), 0o700);

  let hold_next_scan = Arc::new(AtomicBool::new(false));
  let scan_entered = Arc::new(Notify::new());
  let release_scan = Arc::new(Notify::new());
  let sibling_str = sibling.as_str().to_owned();
  let hold_flag = Arc::clone(&hold_next_scan);
  let entered_notify = Arc::clone(&scan_entered);
  let release_notify = Arc::clone(&release_scan);

  let ignored = FsWatcherIgnored::Function(Arc::new(move |path| {
    let pause = path == sibling_str && hold_flag.swap(false, Ordering::AcqRel);
    let entered = Arc::clone(&entered_notify);
    let release = Arc::clone(&release_notify);
    Box::pin(async move {
      if pause {
        entered.notify_one();
        release.notified().await;
      }
      false
    })
  }));

  let (events, mut rx) = PollRecorder::with_notifier();
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: false,
      poll_interval: Some(50),
      aggregate_timeout: Some(20),
    },
    ignored,
  );
  let marker_interned = InternedPath::from(&marker);
  let theme_interned = InternedPath::from(&theme);
  watcher
    .watch(
      (vec![marker_interned.clone()].into_iter(), empty_paths()),
      (empty_paths(), empty_paths()),
      (vec![theme_interned.clone()].into_iter(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;

  tokio::time::sleep(Duration::from_millis(80)).await;
  let build_start = SystemTime::now();
  watcher.pause().expect("pause watcher");

  fs::write(&theme, "export const theme = 'dark';").expect("create theme.js");
  let _ = fs::read_to_string(&theme).expect("read theme.js");

  // Pause an active incremental scan of src so moving theme.js to files queues pending_missing_checks.
  hold_next_scan.store(true, Ordering::Release);
  tokio::time::timeout(Duration::from_secs(5), scan_entered.notified())
    .await
    .expect("incremental scan enters ignored pause");

  // Strip execute bit on src before releasing the scan so the follow-up scan drops theme.js on EACCES
  // and dispatches EntryInitialMissing while symlink_metadata returns PermissionDenied.
  fs::set_permissions(&dir, fs::Permissions::from_mode(0o600)).expect("chmod src 0o600");
  events.clear();
  watcher
    .watch(
      (vec![theme_interned.clone()].into_iter(), empty_paths()),
      (empty_paths(), empty_paths()),
      (empty_paths(), vec![theme_interned.clone()].into_iter()),
      build_start,
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;

  release_scan.notify_one();
  tokio::time::sleep(Duration::from_millis(160)).await;
  assert!(
    !events.has_deleted(&theme) && !events.has_raw_removed(&theme),
    "deferred EntryInitialMissing must not treat EACCES as file deletion"
  );

  fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("restore src 0o700");
  wait_until(&mut rx, || {
    events.has_changed(&theme) && events.has_raw_changed(&theme)
  })
  .await;
  assert!(
    !events.has_deleted(&theme) && !events.has_raw_removed(&theme),
    "recovering permissions after deferred missing check must emit only change"
  );

  events.clear();
  fs::remove_file(&theme).expect("remove theme.js");
  wait_until(&mut rx, || {
    events.has_deleted(&theme) && events.has_raw_removed(&theme)
  })
  .await;

  watcher
    .watch(
      (
        empty_paths(),
        vec![marker_interned, theme_interned].into_iter(),
      ),
      (empty_paths(), empty_paths()),
      (empty_paths(), empty_paths()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;
  watcher.close().await.expect("close poll watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}
