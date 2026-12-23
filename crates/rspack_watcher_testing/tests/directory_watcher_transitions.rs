use std::{
  fs,
  sync::{Arc, Mutex},
  time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsEventKind, FsWatcher, TimeInfoEntry, testing::*,
};

#[derive(Clone, Default)]
struct EventRecorder(Arc<Mutex<Vec<String>>>);

impl EventAggregateHandler for EventRecorder {
  fn on_event_handle(&self, changed: FxHashSet<String>, _: FxHashSet<String>) {
    self.0.lock().expect("lock recorder").extend(changed);
  }
}

impl EventHandler for EventRecorder {}

impl EventRecorder {
  fn clear(&self) {
    self.0.lock().expect("lock recorder").clear();
  }

  fn has_changed(&self, path: &Path) -> bool {
    self
      .0
      .lock()
      .expect("lock recorder")
      .iter()
      .any(|entry| Path::new(entry) == path)
  }
}

#[derive(Default)]
struct WatchUpdate<'a> {
  files_added: &'a [&'a Path],
  files_removed: &'a [&'a Path],
  dirs_added: &'a [&'a Path],
  dirs_removed: &'a [&'a Path],
  missing_added: &'a [&'a Path],
  missing_removed: &'a [&'a Path],
}

fn time_info_state(watcher: &FsWatcher, path: &Path) -> (Option<u64>, bool) {
  let (file_timestamps, _) = watcher.collect_time_info_entries();
  match file_timestamps
    .into_iter()
    .find(|(name, _)| Path::new(name) == path)
  {
    Some((_, TimeInfoEntry::Entry { timestamp, .. })) => (Some(timestamp), false),
    Some((_, TimeInfoEntry::ExistenceOnlyTimeEntry)) => (None, true),
    _ => (None, false),
  }
}

fn intern(path: impl AsRef<Path>) -> InternedPath {
  InternedPath::from(path.as_ref())
}

fn write_file_with_mtime(path: &Path, mtime: SystemTime) {
  fs::File::create(path)
    .expect("create file")
    .set_modified(mtime)
    .expect("set mtime");
}

async fn apply_watch(watcher: &FsWatcher, recorder: &EventRecorder, update: WatchUpdate<'_>) {
  apply_watch_at(watcher, recorder, update, SystemTime::now()).await;
}

async fn apply_watch_at(
  watcher: &FsWatcher,
  recorder: &EventRecorder,
  update: WatchUpdate<'_>,
  start_time: SystemTime,
) {
  let to_iter = |paths: &[&Path]| paths.iter().map(intern).collect::<Vec<_>>().into_iter();
  watcher
    .watch(
      (to_iter(update.files_added), to_iter(update.files_removed)),
      (to_iter(update.dirs_added), to_iter(update.dirs_removed)),
      (
        to_iter(update.missing_added),
        to_iter(update.missing_removed),
      ),
      start_time,
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;
}

async fn wait_until(mut predicate: impl FnMut() -> bool) {
  let deadline = Instant::now() + Duration::from_secs(5);
  while !predicate() {
    assert!(Instant::now() < deadline, "timed out waiting for condition");
    tokio::time::sleep(Duration::from_millis(15)).await;
  }
}

#[tokio::test]
async fn context_entry_replaced_by_directory_and_back_to_file_keeps_notifying() {
  let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let templates = root.join("templates");
  let item = templates.join("item");
  let staging = root.join("staging");
  fs::create_dir(&templates).expect("create templates");
  write_file_with_mtime(&item, old);
  write_file_with_mtime(&staging, old);

  let watcher = FsWatcher::new(Default::default(), Default::default());
  let recorder = EventRecorder::default();
  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      dirs_added: &[&templates],
      ..Default::default()
    },
  )
  .await;
  assert!(time_info_state(&watcher, &item).0.is_some());

  // Replace file with directory while Remove is observed after mkdir (normalized to Change).
  fs::remove_file(&item).expect("remove file");
  fs::create_dir(&item).expect("create dir");
  watcher.trigger_event(&intern(&item), FsEventKind::Remove);
  wait_until(|| time_info_state(&watcher, &item).1).await;

  // Replace directory back with a file via Change event (non-Remove origin) so
  // `unsubscribe_parent` must clear `last_watch_event` rather than leaking the DW.
  fs::remove_dir(&item).expect("remove dir");
  fs::rename(&staging, &item).expect("rename staging to item");
  recorder.clear();
  watcher.trigger_event(&intern(&item), FsEventKind::Change);
  wait_until(|| time_info_state(&watcher, &item).0.is_some() && recorder.has_changed(&templates))
    .await;

  // Subsequent writes to the restored file must continue notifying the context.
  recorder.clear();
  write_file_with_mtime(&item, old + Duration::from_secs(120));
  watcher.trigger_event(&intern(&item), FsEventKind::Change);
  wait_until(|| recorder.has_changed(&templates)).await;

  let (file_timestamps, directory_timestamps) = watcher.collect_time_info_entries();
  assert!(
    !directory_timestamps
      .iter()
      .any(|(name, _)| Path::new(name) == item)
  );
  assert_eq!(
    file_timestamps
      .iter()
      .filter(|(name, _)| Path::new(name) == item)
      .count(),
    1
  );

  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      dirs_removed: &[&templates],
      ..Default::default()
    },
  )
  .await;
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));

  watcher.close().await.expect("close watcher");
}

#[cfg(unix)]
#[tokio::test]
async fn unwatching_directory_symlink_before_parent_preserves_registered_file_timestamp() {
  let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let parent = root.join("assets");
  let target = root.join("shared");
  let link = parent.join("link");
  fs::create_dir(&parent).expect("create parent");
  fs::create_dir(&target).expect("create target");
  fs::File::open(&target)
    .expect("open target")
    .set_modified(old)
    .expect("set target mtime");
  std::os::unix::fs::symlink(&target, &link).expect("create symlink");

  let watcher = FsWatcher::new(Default::default(), Default::default());
  let recorder = EventRecorder::default();
  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      files_added: &[&link],
      dirs_added: &[&parent, &link],
      ..Default::default()
    },
  )
  .await;

  // Stamp `link`'s DirectoryWatcher `last_watch_event` before demoting it to a context file.
  watcher.trigger_event(&intern(&link), FsEventKind::Change);
  tokio::time::sleep(Duration::from_millis(80)).await;

  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      dirs_removed: &[&link],
      ..Default::default()
    },
  )
  .await;
  assert!(time_info_state(&watcher, &link).0.is_some());

  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      dirs_removed: &[&parent],
      ..Default::default()
    },
  )
  .await;
  assert!(time_info_state(&watcher, &link).0.is_some());
  assert!(!time_info_state(&watcher, &link).1);

  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      files_removed: &[&link],
      ..Default::default()
    },
  )
  .await;
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));

  watcher.close().await.expect("close watcher");
}

#[cfg(unix)]
#[tokio::test]
async fn stale_file_mtime_does_not_override_scanned_directory_baseline() {
  let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let dir_mtime = old + Duration::from_secs(30);
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let out_dir = root.join("out");
  let item = out_dir.join("item");
  let stage = root.join("stage");
  let sentinel = root.join("sentinel");
  fs::create_dir(&out_dir).expect("create out_dir");
  write_file_with_mtime(&item, old);
  write_file_with_mtime(&sentinel, old);

  let watcher = FsWatcher::new(Default::default(), Default::default());
  let recorder = EventRecorder::default();
  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      files_added: &[&sentinel],
      missing_added: &[&item],
      ..Default::default()
    },
  )
  .await;
  wait_until(|| time_info_state(&watcher, &item).0.is_some()).await;

  // On macOS APFS, `set_modified(dir_mtime)` clamps `birthtime` down to `dir_mtime`.
  // Anchor `scan_start` before `dir_mtime` so `scan_contexts` deterministically sees
  // `dir_changed = true` on all platforms and establishes `ReportedBaseline::Directory(Some(dir_mtime))`.
  let scan_start = dir_mtime - Duration::from_secs(15);
  fs::create_dir(&stage).expect("create stage");
  fs::File::open(&stage)
    .expect("open stage dir")
    .set_modified(dir_mtime)
    .expect("set stage dir mtime");
  fs::remove_file(&item).expect("remove item file");
  fs::rename(&stage, &item).expect("rename stage to item");

  apply_watch_at(
    &watcher,
    &recorder,
    WatchUpdate {
      dirs_added: &[&out_dir],
      ..Default::default()
    },
    scan_start,
  )
  .await;
  wait_until(|| time_info_state(&watcher, &item).1).await;

  // Flush any in-flight scan/OS aggregate batch from replacing `item` before testing aged suppression.
  write_file_with_mtime(&sentinel, old + Duration::from_secs(45));
  watcher.trigger_event(&intern(&sentinel), FsEventKind::Change);
  wait_until(|| recorder.has_changed(&sentinel)).await;
  tokio::time::sleep(Duration::from_millis(80)).await;

  recorder.clear();
  write_file_with_mtime(&sentinel, old + Duration::from_secs(60));
  watcher.trigger_event(&intern(&item), FsEventKind::Change);
  watcher.trigger_event(&intern(&sentinel), FsEventKind::Change);
  wait_until(|| recorder.has_changed(&sentinel)).await;
  assert!(!recorder.has_changed(&item));

  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      files_removed: &[&sentinel],
      dirs_removed: &[&out_dir],
      missing_removed: &[&item],
      ..Default::default()
    },
  )
  .await;
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));

  watcher.close().await.expect("close watcher");
}

#[cfg(unix)]
#[tokio::test]
async fn missing_directory_backfilled_with_old_mtime_suppresses_aged_duplicates() {
  let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let optional = root.join("optional");
  let generated = optional.join("generated");
  let stage = root.join("stage");
  let sentinel = root.join("sentinel");
  fs::create_dir(&optional).expect("create optional");
  fs::create_dir(&generated).expect("create generated");
  fs::File::open(&generated)
    .expect("open generated")
    .set_modified(old)
    .expect("set generated mtime");
  write_file_with_mtime(&sentinel, old);

  let watcher = FsWatcher::new(Default::default(), Default::default());
  let recorder = EventRecorder::default();
  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      files_added: &[&sentinel],
      missing_added: &[&generated],
      ..Default::default()
    },
  )
  .await;
  wait_until(|| time_info_state(&watcher, &generated).1).await;

  // Flush any initial scan/OS batch before testing aged duplicate suppression on the
  // already-scanned directory baseline.
  write_file_with_mtime(&sentinel, old + Duration::from_secs(10));
  watcher.trigger_event(&intern(&sentinel), FsEventKind::Change);
  wait_until(|| recorder.has_changed(&sentinel)).await;
  tokio::time::sleep(Duration::from_millis(80)).await;

  recorder.clear();
  write_file_with_mtime(&sentinel, old + Duration::from_secs(20));
  watcher.trigger_event(&intern(&generated), FsEventKind::Create);
  watcher.trigger_event(&intern(&generated), FsEventKind::Change);
  watcher.trigger_event(&intern(&sentinel), FsEventKind::Change);
  wait_until(|| recorder.has_changed(&sentinel)).await;
  assert!(
    !recorder.has_changed(&generated),
    "aged Create/Change for an already-scanned missing directory must be suppressed"
  );

  // Removing and recreating the directory with an aged mtime must still report Create,
  // and subsequent aged unchanged events must again be suppressed (#53).
  fs::remove_dir(&generated).expect("remove generated");
  watcher.trigger_event(&intern(&generated), FsEventKind::Remove);
  wait_until(|| !time_info_state(&watcher, &generated).1).await;
  tokio::time::sleep(Duration::from_millis(80)).await;

  recorder.clear();
  fs::create_dir(&stage).expect("create stage");
  fs::File::open(&stage)
    .expect("open stage")
    .set_modified(old)
    .expect("set stage mtime");
  fs::rename(&stage, &generated).expect("rename aged stage into generated");
  watcher.trigger_event(&intern(&generated), FsEventKind::Create);
  wait_until(|| recorder.has_changed(&generated)).await;

  write_file_with_mtime(&sentinel, old + Duration::from_secs(30));
  watcher.trigger_event(&intern(&sentinel), FsEventKind::Change);
  wait_until(|| recorder.has_changed(&sentinel)).await;
  tokio::time::sleep(Duration::from_millis(80)).await;

  recorder.clear();
  write_file_with_mtime(&sentinel, old + Duration::from_secs(40));
  watcher.trigger_event(&intern(&generated), FsEventKind::Change);
  watcher.trigger_event(&intern(&sentinel), FsEventKind::Change);
  wait_until(|| recorder.has_changed(&sentinel)).await;
  assert!(!recorder.has_changed(&generated));

  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      files_removed: &[&sentinel],
      missing_removed: &[&generated],
      ..Default::default()
    },
  )
  .await;
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));

  watcher.close().await.expect("close watcher");
}

fn set_dir_mtime(path: &Path, mtime: SystemTime) {
  let mut options = fs::File::options();
  #[cfg(windows)]
  {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    options.write(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
  }
  #[cfg(not(windows))]
  options.read(true);
  options
    .open(path)
    .expect("open directory for mtime")
    .set_modified(mtime)
    .expect("set directory mtime");
}

#[tokio::test]
async fn aged_duplicate_file_event_does_not_mark_directory_outdated_on_attach() {
  let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let src = root.join("src");
  let watched_file = src.join("ready.js");
  let sibling_file = src.join("sibling.js");
  let sentinel = root.join("sentinel.js");
  fs::create_dir(&src).expect("create src");
  write_file_with_mtime(&watched_file, old);
  write_file_with_mtime(&sibling_file, old);
  write_file_with_mtime(&sentinel, old);
  set_dir_mtime(&src, old);

  let watcher = FsWatcher::new(Default::default(), Default::default());
  let recorder = EventRecorder::default();
  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      files_added: &[&watched_file, &sentinel],
      ..Default::default()
    },
  )
  .await;
  wait_until(|| time_info_state(&watcher, &watched_file).0.is_some()).await;
  tokio::time::sleep(Duration::from_millis(80)).await;

  let since = SystemTime::now();
  tokio::time::sleep(Duration::from_millis(40)).await;
  recorder.clear();

  // Trigger aged duplicate events for both a watched entry and an unwatched sibling.
  watcher.trigger_event(&intern(&watched_file), FsEventKind::Change);
  watcher.trigger_event(&intern(&sibling_file), FsEventKind::Change);
  write_file_with_mtime(&sentinel, old + Duration::from_secs(10));
  watcher.trigger_event(&intern(&sentinel), FsEventKind::Change);
  wait_until(|| recorder.has_changed(&sentinel)).await;
  tokio::time::sleep(Duration::from_millis(80)).await;
  recorder.clear();

  apply_watch_at(
    &watcher,
    &recorder,
    WatchUpdate {
      dirs_added: &[&src],
      ..Default::default()
    },
    since,
  )
  .await;
  write_file_with_mtime(&sentinel, old + Duration::from_secs(20));
  watcher.trigger_event(&intern(&sentinel), FsEventKind::Change);
  wait_until(|| recorder.has_changed(&sentinel)).await;
  tokio::time::sleep(Duration::from_millis(80)).await;

  assert!(
    !recorder.has_changed(&src),
    "aged duplicate events must not advance last_watch_event and mark directory outdated on attach"
  );

  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      files_removed: &[&watched_file, &sentinel],
      dirs_removed: &[&src],
      ..Default::default()
    },
  )
  .await;
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn aged_unchanged_directory_metadata_event_is_suppressed() {
  use notify::{
    Event, EventKind,
    event::{MetadataKind, ModifyKind},
  };

  let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let dir = root.join("src");
  fs::create_dir(&dir).expect("create src");
  set_dir_mtime(&dir, old);

  let mut analyzer = DirectoryAnalyzer::default();
  analyzer
    .update(
      (vec![], vec![]),
      (vec![intern(&dir)], vec![]),
      (vec![], vec![]),
    )
    .await
    .expect("register src context");

  analyzer.on_native_event(
    Event::new(EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)))
      .add_path(dir.as_std_path().to_path_buf()),
  );
  assert!(
    tokio::time::timeout(Duration::from_millis(150), analyzer.next_events())
      .await
      .is_err(),
    "aged directory metadata replay with unchanged mtime must be suppressed"
  );

  let updated = old + Duration::from_secs(60);
  set_dir_mtime(&dir, updated);
  analyzer.on_native_event(
    Event::new(EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)))
      .add_path(dir.as_std_path().to_path_buf()),
  );
  let events = tokio::time::timeout(Duration::from_secs(5), analyzer.next_events())
    .await
    .expect("directory metadata event with changed mtime must still notify");
  assert!(events.contains(&(intern(&dir), FsEventKind::Change)));
}

#[cfg(unix)]
#[tokio::test]
async fn retargeting_symlink_while_unwatching_its_directory_keeps_parent_notified() {
  let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let parent = root.join("templates");
  let target_a = root.join("target-a");
  let target_b = root.join("target-b");
  let link = parent.join("current");
  let staged = root.join("staged");
  let sentinel = root.join("sentinel");
  for dir in [&parent, &target_a, &target_b] {
    fs::create_dir(dir).expect("create dir");
  }
  write_file_with_mtime(&sentinel, old);
  std::os::unix::fs::symlink(&target_a, &link).expect("create link");
  tokio::time::sleep(Duration::from_millis(50)).await;
  std::os::unix::fs::symlink(&target_b, &staged).expect("create staged");
  // Ensure both symlink mtimes are aged beyond filesystem accuracy so #58's suppression check engages.
  tokio::time::sleep(Duration::from_millis(2100)).await;

  let watcher = FsWatcher::new(Default::default(), Default::default());
  let recorder = EventRecorder::default();
  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      files_added: &[&sentinel],
      dirs_added: &[&parent, &link],
      ..Default::default()
    },
  )
  .await;
  wait_until(|| time_info_state(&watcher, &link).0.is_some()).await;
  tokio::time::sleep(Duration::from_millis(80)).await;

  recorder.clear();
  fs::rename(&staged, &link).expect("retarget link");
  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      dirs_removed: &[&link],
      ..Default::default()
    },
  )
  .await;
  watcher.trigger_event(&intern(&link), FsEventKind::Change);
  wait_until(|| recorder.has_changed(&parent)).await;

  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      files_removed: &[&sentinel],
      dirs_removed: &[&parent],
      ..Default::default()
    },
  )
  .await;
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn moving_directory_over_registered_file_tree_discovers_nested_missing_leaf() {
  let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let context = root.join("assets");
  let tree = context.join("tree");
  let feature_file = tree.join("feature");
  let missing_leaf = feature_file.join("index.js");
  let old_tree = root.join("previous");
  let staged = root.join("staged");
  let staged_feature = staged.join("feature");
  let staged_leaf = staged_feature.join("index.js");

  fs::create_dir_all(&tree).expect("create tree");
  fs::create_dir_all(&staged_feature).expect("create staged feature");
  write_file_with_mtime(&feature_file, old);
  write_file_with_mtime(&staged_leaf, old);
  #[cfg(unix)]
  fs::File::open(&staged_feature)
    .expect("open staged feature")
    .set_modified(old)
    .expect("set staged feature mtime");

  let watcher = FsWatcher::new(Default::default(), Default::default());
  let recorder = EventRecorder::default();
  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      files_added: &[&feature_file],
      dirs_added: &[&context],
      missing_added: &[&missing_leaf],
      ..Default::default()
    },
  )
  .await;
  wait_until(|| time_info_state(&watcher, &feature_file).0.is_some()).await;
  tokio::time::sleep(Duration::from_millis(80)).await;

  fs::rename(&tree, &old_tree).expect("move tree away");
  watcher.trigger_event(&intern(&tree), FsEventKind::Remove);
  wait_until(|| time_info_state(&watcher, &feature_file).0.is_none()).await;
  tokio::time::sleep(Duration::from_millis(80)).await;

  recorder.clear();
  fs::rename(&staged, &tree).expect("move staged tree into place");
  watcher.trigger_event(&intern(&tree), FsEventKind::Create);
  wait_until(|| recorder.has_changed(&context) && recorder.has_changed(&missing_leaf)).await;
  assert!(time_info_state(&watcher, &missing_leaf).0.is_some());

  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      files_removed: &[&feature_file],
      dirs_removed: &[&context],
      missing_removed: &[&missing_leaf],
      ..Default::default()
    },
  )
  .await;
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));

  watcher.close().await.expect("close watcher");
}

#[cfg(unix)]
#[tokio::test]
async fn replacing_directory_symlink_with_directory_while_unwatching_keeps_parent_notified() {
  let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let aged_dir_mtime = old + Duration::from_secs(900);
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let parent = root.join("templates");
  let shared = root.join("shared");
  let link = parent.join("current");
  let staged = root.join("staged");
  let sentinel = root.join("sentinel");
  for dir in [&parent, &shared, &staged] {
    fs::create_dir(dir).expect("create dir");
  }
  write_file_with_mtime(&sentinel, old);
  write_file_with_mtime(&staged.join("template.txt"), aged_dir_mtime);
  fs::File::open(&staged)
    .expect("open staged dir")
    .set_modified(aged_dir_mtime)
    .expect("set staged dir mtime");
  std::os::unix::fs::symlink(&shared, &link).expect("create link");

  let watcher = FsWatcher::new(Default::default(), Default::default());
  let recorder = EventRecorder::default();
  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      files_added: &[&link, &sentinel],
      dirs_added: &[&parent, &link],
      ..Default::default()
    },
  )
  .await;
  wait_until(|| time_info_state(&watcher, &link).0.is_some()).await;
  tokio::time::sleep(Duration::from_millis(80)).await;

  fs::remove_file(&link).expect("unlink symlink");
  fs::rename(&staged, &link).expect("materialize directory");
  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      dirs_removed: &[&link],
      ..Default::default()
    },
  )
  .await;

  recorder.clear();
  watcher.trigger_event(&intern(&link), FsEventKind::Change);
  wait_until(|| recorder.has_changed(&parent)).await;
  assert!(time_info_state(&watcher, &link).1);

  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      files_removed: &[&link, &sentinel],
      dirs_removed: &[&parent],
      ..Default::default()
    },
  )
  .await;
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn moving_away_nested_context_while_unwatching_it_sweeps_deleted_descendants() {
  let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let parent = root.join("templates");
  let inner = parent.join("parts");
  let nested = inner.join("nested");
  let leaf = nested.join("theme.txt");
  let archived = root.join("archived");
  let sentinel = root.join("sentinel");

  fs::create_dir_all(&nested).expect("create nested");
  write_file_with_mtime(&leaf, old);
  write_file_with_mtime(&sentinel, old);

  let watcher = FsWatcher::new(Default::default(), Default::default());
  let recorder = EventRecorder::default();
  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      files_added: &[&sentinel],
      dirs_added: &[&parent, &inner],
      ..Default::default()
    },
  )
  .await;
  wait_until(|| time_info_state(&watcher, &leaf).0.is_some()).await;
  tokio::time::sleep(Duration::from_millis(80)).await;

  recorder.clear();
  fs::rename(&inner, &archived).expect("move parts away");
  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      dirs_removed: &[&inner],
      ..Default::default()
    },
  )
  .await;
  watcher.trigger_event(&intern(&inner), FsEventKind::Remove);
  wait_until(|| recorder.has_changed(&parent)).await;

  let (file_timestamps, directory_timestamps) = watcher.collect_time_info_entries();
  assert!(
    !file_timestamps
      .iter()
      .any(|(name, _)| Path::new(name) == leaf),
    "deleted leaf must not remain in fileTimestamps after inner context withdrawal"
  );
  assert!(
    !directory_timestamps
      .iter()
      .any(|(name, _)| Path::new(name) == nested),
    "deleted nested directory must not remain in directoryTimestamps after inner context withdrawal"
  );

  recorder.clear();
  fs::create_dir(&inner).expect("recreate empty parts");
  watcher.trigger_event(&intern(&inner), FsEventKind::Create);
  wait_until(|| recorder.has_changed(&parent)).await;

  let (file_timestamps, directory_timestamps) = watcher.collect_time_info_entries();
  assert!(
    !file_timestamps
      .iter()
      .any(|(name, _)| Path::new(name) == leaf)
  );
  assert!(
    !directory_timestamps
      .iter()
      .any(|(name, _)| Path::new(name) == nested)
  );

  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      files_removed: &[&sentinel],
      dirs_removed: &[&parent],
      ..Default::default()
    },
  )
  .await;
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));

  watcher.close().await.expect("close watcher");
}

#[cfg(unix)]
#[tokio::test]
async fn unwatching_directory_symlink_sweeps_its_descendants_while_keeping_parent_entry() {
  let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let parent = root.join("templates");
  let target = root.join("shared");
  let target_leaf = target.join("theme.txt");
  let link = parent.join("current");
  let link_leaf = link.join("theme.txt");

  fs::create_dir_all(&parent).expect("create parent");
  fs::create_dir_all(&target).expect("create target");
  write_file_with_mtime(&target_leaf, old);
  std::os::unix::fs::symlink(&target, &link).expect("create symlink");

  let watcher = FsWatcher::new(Default::default(), Default::default());
  let recorder = EventRecorder::default();
  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      dirs_added: &[&parent, &link],
      ..Default::default()
    },
  )
  .await;
  wait_until(|| {
    time_info_state(&watcher, &link).0.is_some()
      && time_info_state(&watcher, &link_leaf).0.is_some()
  })
  .await;

  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      dirs_removed: &[&link],
      ..Default::default()
    },
  )
  .await;
  assert!(time_info_state(&watcher, &link).0.is_some());
  assert!(time_info_state(&watcher, &link_leaf).0.is_none());

  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      dirs_removed: &[&parent],
      ..Default::default()
    },
  )
  .await;
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));

  watcher.close().await.expect("close watcher");
}
