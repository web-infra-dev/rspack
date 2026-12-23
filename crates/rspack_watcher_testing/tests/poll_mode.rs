use std::{
  fs,
  sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
  },
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path, Utf8PathBuf};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
  TimeInfoEntries, TimeInfoEntry, testing::watcher_counts,
};
use tokio::sync::{Notify, mpsc};

#[derive(Default)]
struct RecordedEvents {
  changed: Vec<String>,
  deleted: Vec<String>,
  raw_changed: Vec<String>,
  raw_removed: Vec<String>,
}

#[derive(Clone)]
struct PollRecorder {
  state: Arc<Mutex<RecordedEvents>>,
  notify_tx: mpsc::UnboundedSender<()>,
}

impl PollRecorder {
  fn with_notifier() -> (Self, mpsc::UnboundedReceiver<()>) {
    let (notify_tx, rx) = mpsc::unbounded_channel();
    (
      Self {
        state: Arc::default(),
        notify_tx,
      },
      rx,
    )
  }

  fn clear(&self) {
    let mut state = self.state.lock().expect("lock events");
    state.changed.clear();
    state.deleted.clear();
    state.raw_changed.clear();
    state.raw_removed.clear();
  }

  fn contains(&self, pick: impl FnOnce(&RecordedEvents) -> &[String], path: &Path) -> bool {
    let state = self.state.lock().expect("lock events");
    pick(&state).iter().any(|item| Path::new(item) == path)
  }

  fn has_changed(&self, path: &Path) -> bool {
    self.contains(|s| &s.changed, path)
  }

  fn has_deleted(&self, path: &Path) -> bool {
    self.contains(|s| &s.deleted, path)
  }

  fn has_raw_changed(&self, path: &Path) -> bool {
    self.contains(|s| &s.raw_changed, path)
  }

  fn has_raw_removed(&self, path: &Path) -> bool {
    self.contains(|s| &s.raw_removed, path)
  }
}

impl EventAggregateHandler for PollRecorder {
  fn on_event_handle(&self, changed: FxHashSet<String>, deleted: FxHashSet<String>) {
    let mut state = self.state.lock().expect("lock events");
    state.changed.extend(changed);
    state.deleted.extend(deleted);
    let _ = self.notify_tx.send(());
  }
}

impl EventHandler for PollRecorder {
  fn on_change(&self, changed_file: String) -> rspack_error::Result<()> {
    self
      .state
      .lock()
      .expect("lock events")
      .raw_changed
      .push(changed_file);
    let _ = self.notify_tx.send(());
    Ok(())
  }

  fn on_delete(&self, file: String) -> rspack_error::Result<()> {
    self
      .state
      .lock()
      .expect("lock events")
      .raw_removed
      .push(file);
    let _ = self.notify_tx.send(());
    Ok(())
  }
}

struct PollHarness {
  watcher: FsWatcher,
  events: PollRecorder,
  rx: mpsc::UnboundedReceiver<()>,
}

impl PollHarness {
  fn new(poll_interval: u32, aggregate_timeout: u32, ignored: FsWatcherIgnored) -> Self {
    Self::with_options(false, poll_interval, aggregate_timeout, ignored)
  }

  fn with_options(
    follow_symlinks: bool,
    poll_interval: u32,
    aggregate_timeout: u32,
    ignored: FsWatcherIgnored,
  ) -> Self {
    let (events, rx) = PollRecorder::with_notifier();
    let watcher = FsWatcher::new(
      FsWatcherOptions {
        follow_symlinks,
        poll_interval: Some(poll_interval),
        aggregate_timeout: Some(aggregate_timeout),
      },
      ignored,
    );
    Self {
      watcher,
      events,
      rx,
    }
  }

  fn default_poll() -> Self {
    Self::new(50, 30, FsWatcherIgnored::None)
  }

  async fn watch(
    &self,
    files: (&[&Path], &[&Path]),
    dirs: (&[&Path], &[&Path]),
    missing: (&[&Path], &[&Path]),
    start_time: SystemTime,
  ) {
    fn to_interned(paths: &[&Path]) -> impl Iterator<Item = InternedPath> {
      paths
        .iter()
        .map(|p| InternedPath::from(*p))
        .collect::<Vec<_>>()
        .into_iter()
    }
    self
      .watcher
      .watch(
        (to_interned(files.0), to_interned(files.1)),
        (to_interned(dirs.0), to_interned(dirs.1)),
        (to_interned(missing.0), to_interned(missing.1)),
        start_time,
        Box::new(self.events.clone()),
        Box::new(self.events.clone()),
      )
      .await;
  }

  async fn watch_now(&self, files: &[&Path], dirs: &[&Path], missing: &[&Path]) {
    self
      .watch((files, &[]), (dirs, &[]), (missing, &[]), SystemTime::now())
      .await;
  }

  async fn wait_until(&mut self, mut cond: impl FnMut(&FsWatcher, &PollRecorder) -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
      if cond(&self.watcher, &self.events) {
        return;
      }
      let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
      assert!(!remaining.is_zero(), "timed out waiting for poll condition");
      let _ = tokio::time::timeout(remaining.min(Duration::from_millis(50)), self.rx.recv()).await;
    }
  }

  async fn unwatch_and_close(self, files: &[&Path], dirs: &[&Path], missing: &[&Path]) {
    self
      .watch((&[], files), (&[], dirs), (&[], missing), SystemTime::now())
      .await;
    self.watcher.close().await.expect("close poll watcher");
    assert_eq!(watcher_counts(&self.watcher), (0, (0, 0)));
  }
}

fn temp_root() -> (tempfile::TempDir, Utf8PathBuf) {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  (temp, root)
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

fn find_entry(entries: &TimeInfoEntries, path: &Path) -> Option<TimeInfoEntry> {
  entries
    .iter()
    .find(|(name, _)| Path::new(name) == path)
    .map(|(_, entry)| entry.clone())
}

fn scan_pause_ignored(
  target_path: &Path,
) -> (FsWatcherIgnored, Arc<AtomicBool>, Arc<Notify>, Arc<Notify>) {
  let hold = Arc::new(AtomicBool::new(false));
  let entered = Arc::new(Notify::new());
  let release = Arc::new(Notify::new());
  let target = target_path.as_str().to_owned();
  let hold_flag = Arc::clone(&hold);
  let entered_notify = Arc::clone(&entered);
  let release_notify = Arc::clone(&release);

  let ignored = FsWatcherIgnored::Function(Arc::new(move |path| {
    let pause = path == target && hold_flag.swap(false, Ordering::AcqRel);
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
  (ignored, hold, entered, release)
}

#[cfg(unix)]
struct RestorePermissionsOnDrop(Utf8PathBuf, u32);

#[cfg(unix)]
impl Drop for RestorePermissionsOnDrop {
  fn drop(&mut self) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(self.1));
  }
}

#[cfg(unix)]
fn enforces_mode(root: &Path, mode: u32, probe_child: bool) -> bool {
  use std::os::unix::fs::PermissionsExt;
  let probe = root.join(format!("perm_probe_{mode:o}"));
  fs::create_dir(&probe).expect("create probe dir");
  let child = probe.join("file.js");
  if probe_child {
    fs::write(&child, "ok").expect("create probe file");
  }
  let _restore = RestorePermissionsOnDrop(probe.clone(), 0o700);
  fs::set_permissions(&probe, fs::Permissions::from_mode(mode)).expect("chmod probe");
  if probe_child {
    fs::symlink_metadata(&child).is_err()
  } else {
    fs::read_dir(&probe).is_err()
  }
}

#[tokio::test]
async fn poll_detects_file_create_modify_and_remove() {
  let (_temp, root) = temp_root();
  let dir = root.join("src");
  fs::create_dir(&dir).expect("create src");
  let existing = dir.join("existing.js");
  write_with_past_mtime(&existing, "v0", 5);

  let mut h = PollHarness::default_poll();
  h.watch_now(&[&existing], &[&dir], &[]).await;

  tokio::time::sleep(Duration::from_millis(80)).await;
  h.events.clear();
  let created = dir.join("created.js");
  write_with_past_mtime(&created, "new", 2);
  h.wait_until(|_, e| e.has_changed(&dir) && e.has_raw_changed(&created))
    .await;

  tokio::time::sleep(Duration::from_millis(80)).await;
  h.events.clear();
  fs::write(&existing, "v1").expect("modify existing");
  h.wait_until(|_, e| e.has_changed(&existing)).await;

  tokio::time::sleep(Duration::from_millis(80)).await;
  h.events.clear();
  fs::remove_file(&existing).expect("remove existing");
  h.wait_until(|_, e| e.has_deleted(&existing) && e.has_raw_removed(&existing))
    .await;

  h.unwatch_and_close(&[&existing], &[&dir], &[]).await;
}

#[tokio::test]
async fn poll_recovers_absent_directory_and_nested_file() {
  let (_temp, root) = temp_root();
  let target = root.join("missing_dir/nested/app.js");

  let mut h = PollHarness::default_poll();
  h.watch_now(&[&target], &[], &[&target]).await;

  tokio::time::sleep(Duration::from_millis(80)).await;
  h.events.clear();
  fs::create_dir_all(target.parent().expect("parent")).expect("create missing_dir/nested");
  write_with_past_mtime(&target, "v1", 2);
  h.wait_until(|_, e| e.has_changed(&target)).await;

  tokio::time::sleep(Duration::from_millis(80)).await;
  h.events.clear();
  fs::write(&target, "v2").expect("edit recovered file");
  h.wait_until(|_, e| e.has_changed(&target)).await;

  h.unwatch_and_close(&[&target], &[], &[&target]).await;
}

#[tokio::test]
async fn poll_detects_watched_directory_removal_and_recreation() {
  let (_temp, root) = temp_root();
  let watched_dir = root.join("watched_dir");
  fs::create_dir(&watched_dir).expect("create watched_dir");
  write_with_past_mtime(&watched_dir.join("sub.js"), "v0", 5);

  let mut h = PollHarness::default_poll();
  h.watch_now(&[], &[&watched_dir], &[]).await;

  tokio::time::sleep(Duration::from_millis(80)).await;
  fs::remove_dir_all(&watched_dir).expect("remove watched_dir");
  h.wait_until(|w, _| {
    find_entry(&w.collect_time_info_entries().1, &watched_dir) == Some(TimeInfoEntry::Null)
  })
  .await;

  h.events.clear();
  fs::create_dir(&watched_dir).expect("recreate watched_dir");
  write_with_past_mtime(&watched_dir.join("new.js"), "v1", 2);
  h.wait_until(|w, e| {
    e.has_changed(&watched_dir)
      && matches!(
        find_entry(&w.collect_time_info_entries().1, &watched_dir),
        Some(TimeInfoEntry::OnlySafeTimeEntry { .. })
      )
  })
  .await;

  h.unwatch_and_close(&[], &[&watched_dir], &[]).await;
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn poll_follows_symlinked_directory_and_file() {
  use std::os::unix::fs::symlink;

  let (_temp, root) = temp_root();
  let real_dir = root.join("real_dir");
  fs::create_dir(&real_dir).expect("create real_dir");
  let real_file = real_dir.join("item.js");
  write_with_past_mtime(&real_file, "v0", 5);

  let link_dir = root.join("link_dir");
  let link_file = root.join("link_file.js");
  symlink(&real_dir, &link_dir).expect("symlink dir");
  symlink(&real_file, &link_file).expect("symlink file");

  let mut h = PollHarness::with_options(true, 50, 30, FsWatcherIgnored::None);
  h.watch_now(&[&link_file], &[&link_dir], &[]).await;

  tokio::time::sleep(Duration::from_millis(80)).await;
  h.events.clear();
  fs::write(&real_file, "v1").expect("edit symlink target file");
  h.wait_until(|_, e| e.has_changed(&link_dir) && e.has_changed(&link_file))
    .await;

  h.unwatch_and_close(&[&link_file], &[&link_dir], &[]).await;
}

#[cfg(unix)]
#[tokio::test]
async fn poll_symlink_without_follow_tracks_link_mtime() {
  use std::{os::unix::fs::symlink, time::UNIX_EPOCH};

  let (_temp, root) = temp_root();
  let dir = root.join("src");
  fs::create_dir(&dir).expect("create src");
  let a = root.join("a.js");
  let b = root.join("b.js");
  let theme = dir.join("theme.js");
  let fixed_mtime = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  for (path, body) in [(&a, "one"), (&b, "two")] {
    fs::write(path, body).expect("write target");
    fs::OpenOptions::new()
      .write(true)
      .open(path)
      .expect("open target")
      .set_modified(fixed_mtime)
      .expect("set fixed mtime");
  }
  symlink("../a.js", &theme).expect("symlink theme -> a");

  let mut h = PollHarness::new(250, 30, FsWatcherIgnored::None);
  h.watch_now(&[&theme], &[], &[]).await;
  tokio::time::sleep(Duration::from_millis(320)).await;

  // Atomically retargeting to b.js while a.js and b.js share fixed_mtime must notify via link mtime.
  let staged = root.join("staged_theme.js");
  symlink("../b.js", &staged).expect("symlink staged -> b");
  h.events.clear();
  fs::rename(&staged, &theme).expect("atomically replace symlink");
  h.wait_until(|_, e| e.has_changed(&theme) && e.has_raw_changed(&theme))
    .await;
  assert!(!h.events.has_deleted(&theme) && !h.events.has_raw_removed(&theme));

  // Editing only the target must not notify when follow_symlinks is false.
  h.events.clear();
  fs::write(&b, "two-updated").expect("modify target b");
  tokio::time::sleep(Duration::from_millis(350)).await;
  assert!(!h.events.has_changed(&theme) && !h.events.has_raw_changed(&theme));

  h.events.clear();
  fs::remove_file(&theme).expect("remove symlink");
  h.wait_until(|_, e| e.has_deleted(&theme) && e.has_raw_removed(&theme))
    .await;

  h.unwatch_and_close(&[&theme], &[], &[]).await;
}

#[tokio::test]
async fn poll_missing_directory_tracks_existence_transitions() {
  let (_temp, root) = temp_root();
  let aged_dir = root.join("aged_src");
  fs::create_dir(&aged_dir).expect("create aged_src");

  let mut h = PollHarness::default_poll();
  h.watch(
    (&[], &[]),
    (&[], &[]),
    (&[&aged_dir], &[]),
    SystemTime::now() + Duration::from_secs(5),
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  assert!(!h.events.has_changed(&aged_dir) && !h.events.has_raw_changed(&aged_dir));

  fs::write(aged_dir.join("inner.js"), "v1").expect("write inner file");
  tokio::time::sleep(Duration::from_millis(180)).await;
  assert!(!h.events.has_changed(&aged_dir) && !h.events.has_raw_changed(&aged_dir));

  fs::remove_dir_all(&aged_dir).expect("remove aged_src");
  h.wait_until(|_, e| e.has_deleted(&aged_dir) && e.has_raw_removed(&aged_dir))
    .await;

  h.events.clear();
  fs::create_dir(&aged_dir).expect("recreate aged_src");
  h.wait_until(|_, e| e.has_changed(&aged_dir) && e.has_raw_changed(&aged_dir))
    .await;

  // Fresh missing directory notifies once on initial discovery and does not repeat on later polls.
  let fresh_dir = root.join("fresh_parent/fresh_src");
  fs::create_dir_all(&fresh_dir).expect("create fresh_parent/fresh_src");
  h.events.clear();
  h.watch_now(&[], &[], &[&fresh_dir]).await;
  h.wait_until(|_, e| e.has_changed(&fresh_dir)).await;
  h.events.clear();
  tokio::time::sleep(Duration::from_millis(200)).await;
  assert!(!h.events.has_changed(&fresh_dir) && !h.events.has_raw_changed(&fresh_dir));

  h.unwatch_and_close(&[], &[], &[&aged_dir, &fresh_dir])
    .await;
}

#[tokio::test]
async fn poll_schedules_many_directories_and_cancels_unwatched() {
  let (_temp, root) = temp_root();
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

  let mut h = PollHarness::default_poll();
  let dir_refs: Vec<&Path> = dirs.iter().map(Utf8PathBuf::as_path).collect();
  h.watch_now(&[], &dir_refs, &[]).await;

  tokio::time::sleep(Duration::from_millis(120)).await;
  let (unwatched, kept) = dir_refs.split_at(16);
  h.watch((&[], &[]), (&[], unwatched), (&[], &[]), SystemTime::now())
    .await;

  tokio::time::sleep(Duration::from_millis(100)).await;
  h.events.clear();
  fs::write(&files[0], "unwatched-v1").expect("write unwatched");
  fs::write(&files[16], "kept-16-v1").expect("write kept 16");
  fs::write(&files[24], "kept-24-v1").expect("write kept 24");
  fs::write(&files[31], "kept-31-v1").expect("write kept 31");

  h.wait_until(|_, e| {
    e.has_changed(&dirs[16]) && e.has_changed(&dirs[24]) && e.has_changed(&dirs[31])
  })
  .await;
  assert!(!h.events.has_changed(&dirs[0]) && !h.events.has_raw_changed(&files[0]));

  h.unwatch_and_close(&[], kept, &[]).await;
}

#[tokio::test]
async fn poll_unwatching_file_while_retaining_missing_keeps_quiet() {
  let (_temp, root) = temp_root();
  let file = root.join("shared.js");
  write_with_past_mtime(&file, "v0", 5);

  let mut h = PollHarness::default_poll();
  h.watch_now(&[&file], &[], &[&file]).await;

  tokio::time::sleep(Duration::from_millis(80)).await;
  h.events.clear();
  h.watch((&[], &[&file]), (&[], &[]), (&[], &[]), SystemTime::now())
    .await;

  tokio::time::sleep(Duration::from_millis(220)).await;
  assert!(!h.events.has_changed(&file) && !h.events.has_raw_changed(&file));

  fs::write(&file, "v1").expect("modify shared.js");
  h.wait_until(|_, e| e.has_changed(&file) && e.has_raw_changed(&file))
    .await;

  h.unwatch_and_close(&[], &[], &[&file]).await;
}

#[tokio::test]
async fn poll_reports_dependency_removed_before_attach() {
  let (_temp, root) = temp_root();
  let dir = root.join("src");
  fs::create_dir(&dir).expect("create src");
  let marker = dir.join("marker.js");
  let sibling = dir.join("sibling.js");
  let transient = dir.join("transient.js");
  let mid_scan = dir.join("mid_scan.js");
  write_with_past_mtime(&marker, "m0", 5);
  write_with_past_mtime(&sibling, "s0", 5);

  let (ignored, hold_scan, scan_entered, release_scan) = scan_pause_ignored(&sibling);
  let mut h = PollHarness::new(50, 20, ignored);
  h.watch_now(&[&marker], &[], &[]).await;

  // 1) Created, read, and deleted strictly between poll ticks.
  tokio::time::sleep(Duration::from_millis(80)).await;
  let build_start = SystemTime::now();
  h.watcher.pause().expect("pause watcher");
  fs::write(&transient, "v1").expect("create transient");
  let _ = fs::read_to_string(&transient).expect("read transient");
  fs::remove_file(&transient).expect("remove transient");
  tokio::time::sleep(Duration::from_millis(120)).await;

  h.events.clear();
  h.watch((&[&transient], &[]), (&[], &[]), (&[], &[]), build_start)
    .await;
  h.wait_until(|_, e| e.has_deleted(&transient) && e.has_raw_removed(&transient))
    .await;

  // 2) Deleted across poll ticks, then registered while an incremental scan is active.
  let build_start2 = SystemTime::now();
  h.watcher.pause().expect("pause watcher");
  fs::write(&mid_scan, "v1").expect("create mid_scan");
  tokio::time::sleep(Duration::from_millis(120)).await;
  fs::remove_file(&mid_scan).expect("remove mid_scan");
  tokio::time::sleep(Duration::from_millis(120)).await;

  hold_scan.store(true, Ordering::Release);
  tokio::time::timeout(Duration::from_secs(5), scan_entered.notified())
    .await
    .expect("scan paused");

  h.events.clear();
  h.watch((&[&mid_scan], &[]), (&[], &[]), (&[], &[]), build_start2)
    .await;
  release_scan.notify_one();
  h.wait_until(|_, e| e.has_deleted(&mid_scan) && e.has_raw_removed(&mid_scan))
    .await;

  h.events.clear();
  fs::write(&mid_scan, "v2").expect("recreate mid_scan");
  h.wait_until(|_, e| e.has_changed(&mid_scan) && e.has_raw_changed(&mid_scan))
    .await;

  h.unwatch_and_close(&[&marker, &transient, &mid_scan], &[], &[])
    .await;
}

#[tokio::test]
async fn poll_moving_created_file_from_missing_to_files_emits_only_change() {
  let (_temp, root) = temp_root();
  let dir = root.join("src");
  fs::create_dir(&dir).expect("create src");
  let marker = dir.join("marker.js");
  let theme = dir.join("theme.js");
  write_with_past_mtime(&marker, "m0", 5);

  let mut h = PollHarness::new(250, 30, FsWatcherIgnored::None);
  h.watch_now(&[&marker], &[], &[&theme]).await;

  let build_start = SystemTime::now();
  h.watcher.pause().expect("pause watcher");
  tokio::time::sleep(Duration::from_millis(320)).await;

  fs::write(&theme, "export const theme = 'dark';").expect("create theme.js");
  let _ = fs::read_to_string(&theme).expect("read theme.js");

  h.events.clear();
  h.watch((&[&theme], &[]), (&[], &[]), (&[], &[&theme]), build_start)
    .await;

  h.wait_until(|_, e| e.has_changed(&theme) && e.has_raw_changed(&theme))
    .await;
  assert!(!h.events.has_deleted(&theme) && !h.events.has_raw_removed(&theme));

  h.unwatch_and_close(&[&marker, &theme], &[], &[]).await;
}

#[cfg(unix)]
#[tokio::test]
async fn poll_recovers_unreadable_directory_even_with_slow_scans() {
  use std::os::unix::fs::PermissionsExt;

  let (_temp, root) = temp_root();
  if !enforces_mode(&root, 0o111, false) {
    return;
  }

  let dir = root.join("src");
  fs::create_dir(&dir).expect("create src");
  let entry = dir.join("entry.js");
  let sibling = dir.join("sibling.js");
  write_with_past_mtime(&entry, "v0", 5);
  write_with_past_mtime(&sibling, "sib", 5);
  let _restore = RestorePermissionsOnDrop(dir.clone(), 0o700);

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

  let mut h = PollHarness::new(50, 30, ignored);
  h.watch_now(&[&entry], &[], &[]).await;

  tokio::time::sleep(Duration::from_millis(100)).await;
  h.events.clear();
  fs::set_permissions(&dir, fs::Permissions::from_mode(0o111)).expect("chmod src 0o111");
  h.wait_until(|_, e| e.has_raw_removed(&entry)).await;

  // Keep scan duration > poll_interval while restoring read permission to ensure recovery completes.
  delay_enabled.store(true, Ordering::Release);
  h.events.clear();
  fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("chmod src 0o700");
  h.wait_until(|_, e| e.has_changed(&entry)).await;

  h.events.clear();
  fs::write(&entry, "v1").expect("modify entry after recovery");
  h.wait_until(|_, e| e.has_changed(&entry) && e.has_raw_changed(&entry))
    .await;

  delay_enabled.store(false, Ordering::Release);
  h.unwatch_and_close(&[&entry], &[], &[]).await;
}

#[cfg(unix)]
#[tokio::test]
async fn poll_unsearchable_parent_during_attach_does_not_emit_remove() {
  use std::os::unix::fs::PermissionsExt;

  let (_temp, root) = temp_root();
  if !enforces_mode(&root, 0o600, true) {
    return;
  }

  let dir = root.join("src");
  fs::create_dir(&dir).expect("create src");
  let marker = dir.join("marker.js");
  let sibling = dir.join("sibling.js");
  let direct = dir.join("direct.js");
  let deferred = dir.join("deferred.js");
  write_with_past_mtime(&marker, "m0", 5);
  write_with_past_mtime(&sibling, "s0", 5);
  let _restore = RestorePermissionsOnDrop(dir.clone(), 0o700);

  let (ignored, hold_scan, scan_entered, release_scan) = scan_pause_ignored(&sibling);
  let mut h = PollHarness::new(80, 20, ignored);
  h.watch_now(&[&marker], &[], &[&direct, &deferred]).await;

  // 1) Direct attach check with parent dir at 0o600 (EACCES).
  let build_start = SystemTime::now();
  h.watcher.pause().expect("pause watcher");
  tokio::time::sleep(Duration::from_millis(140)).await;
  fs::write(&direct, "v1").expect("create direct.js");
  fs::set_permissions(&dir, fs::Permissions::from_mode(0o600)).expect("chmod src 0o600");
  h.events.clear();
  h.watch(
    (&[&direct], &[]),
    (&[], &[]),
    (&[], &[&direct]),
    build_start,
  )
  .await;
  fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("restore src 0o700");

  h.wait_until(|_, e| e.has_changed(&direct) && e.has_raw_changed(&direct))
    .await;
  assert!(!h.events.has_deleted(&direct) && !h.events.has_raw_removed(&direct));

  // 2) Deferred attach check (registered mid-scan) while parent dir is 0o600.
  let build_start2 = SystemTime::now();
  h.watcher.pause().expect("pause watcher");
  fs::write(&deferred, "v1").expect("create deferred.js");
  hold_scan.store(true, Ordering::Release);
  tokio::time::timeout(Duration::from_secs(5), scan_entered.notified())
    .await
    .expect("scan paused");

  fs::set_permissions(&dir, fs::Permissions::from_mode(0o600)).expect("chmod src 0o600");
  h.events.clear();
  h.watch(
    (&[&deferred], &[]),
    (&[], &[]),
    (&[], &[&deferred]),
    build_start2,
  )
  .await;
  release_scan.notify_one();
  tokio::time::sleep(Duration::from_millis(180)).await;
  assert!(!h.events.has_deleted(&deferred) && !h.events.has_raw_removed(&deferred));

  fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("restore src 0o700");
  h.wait_until(|_, e| e.has_changed(&deferred) && e.has_raw_changed(&deferred))
    .await;
  assert!(!h.events.has_deleted(&deferred) && !h.events.has_raw_removed(&deferred));

  // Subsequent genuine removal is still reported.
  h.events.clear();
  fs::remove_file(&deferred).expect("remove deferred.js");
  h.wait_until(|_, e| e.has_deleted(&deferred) && e.has_raw_removed(&deferred))
    .await;

  // 3) File deleted before first registration while parent dir is 0o600 must still emit Remove.
  let gone_dir = root.join("gone_src");
  fs::create_dir(&gone_dir).expect("create gone_src");
  let gone = gone_dir.join("gone.js");
  let _restore_gone = RestorePermissionsOnDrop(gone_dir.clone(), 0o700);
  let build_start3 = SystemTime::now();
  fs::write(&gone, "v1").expect("create gone.js");
  let _ = fs::read_to_string(&gone).expect("read gone.js");
  fs::remove_file(&gone).expect("remove gone.js");
  fs::set_permissions(&gone_dir, fs::Permissions::from_mode(0o600)).expect("chmod gone_src 0o600");

  h.events.clear();
  h.watch((&[&gone], &[]), (&[], &[]), (&[], &[]), build_start3)
    .await;
  fs::set_permissions(&gone_dir, fs::Permissions::from_mode(0o700))
    .expect("restore gone_src 0o700");
  h.wait_until(|_, e| e.has_deleted(&gone) && e.has_raw_removed(&gone))
    .await;

  h.unwatch_and_close(&[&marker, &direct, &deferred, &gone], &[], &[])
    .await;
}
