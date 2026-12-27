#[cfg(unix)]
use std::os::unix::fs::symlink as symlink_dir;
#[cfg(windows)]
use std::os::windows::fs::symlink_dir;
use std::{
  fs,
  sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
  },
  time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path, Utf8PathBuf as PathBuf};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsEventKind, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
  TimeInfoEntries, TimeInfoEntry,
};
use tokio::sync::Notify;

#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<String>>>);

impl Recorder {
  fn contains(&self, path: &str) -> bool {
    self
      .0
      .lock()
      .expect("lock recorder")
      .iter()
      .any(|entry| entry == path)
  }

  fn clear(&self) {
    self.0.lock().expect("lock recorder").clear();
  }
}

impl EventAggregateHandler for Recorder {
  fn on_event_handle(&self, changed: FxHashSet<String>, deleted: FxHashSet<String>) {
    let mut log = self.0.lock().expect("lock recorder");
    log.extend(changed);
    log.extend(deleted);
  }
}

impl EventHandler for Recorder {
  fn on_change(&self, changed_file: String) -> rspack_error::Result<()> {
    self.0.lock().expect("lock recorder").push(changed_file);
    Ok(())
  }
}

fn intern(path: impl AsRef<Path>) -> InternedPath {
  InternedPath::from(path.as_ref())
}

fn find_entry<'a>(entries: &'a TimeInfoEntries, target: &Path) -> Option<&'a TimeInfoEntry> {
  entries
    .iter()
    .find(|(path, _)| Path::new(path) == target)
    .map(|(_, entry)| entry)
}

fn find_all_entries<'a>(entries: &'a TimeInfoEntries, target: &Path) -> Vec<&'a TimeInfoEntry> {
  entries
    .iter()
    .filter(|(path, _)| Path::new(path) == target)
    .map(|(_, entry)| entry)
    .collect()
}

fn write_with_mtime(path: &Path, content: &str, mtime: SystemTime) {
  fs::write(path, content).expect("write file");
  fs::File::options()
    .write(true)
    .open(path)
    .expect("open file for mtime")
    .set_modified(mtime)
    .expect("set mtime");
}

async fn watch_all(
  watcher: &FsWatcher,
  recorder: &Recorder,
  files: (&[PathBuf], &[PathBuf]),
  dirs: (&[PathBuf], &[PathBuf]),
  missing: (&[PathBuf], &[PathBuf]),
) {
  let to_iter = |items: &[PathBuf]| items.iter().map(intern).collect::<Vec<_>>().into_iter();
  watcher
    .watch(
      (to_iter(files.0), to_iter(files.1)),
      (to_iter(dirs.0), to_iter(dirs.1)),
      (to_iter(missing.0), to_iter(missing.1)),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;
}

async fn watch_paths(
  watcher: &FsWatcher,
  recorder: &Recorder,
  files: (&[PathBuf], &[PathBuf]),
  dirs: (&[PathBuf], &[PathBuf]),
) {
  watch_all(watcher, recorder, files, dirs, (&[], &[])).await;
}

struct ExplicitGate {
  released: AtomicBool,
  notify: Notify,
}

impl ExplicitGate {
  fn new() -> Arc<Self> {
    Arc::new(Self {
      released: AtomicBool::new(false),
      notify: Notify::new(),
    })
  }

  fn release(&self) {
    self.released.store(true, Ordering::SeqCst);
    self.notify.notify_waiters();
  }

  async fn wait(&self) {
    loop {
      let notified = self.notify.notified();
      tokio::pin!(notified);
      notified.as_mut().enable();
      if self.released.load(Ordering::SeqCst) {
        return;
      }
      notified.await;
    }
  }
}

struct ReleaseOnDrop(Arc<ExplicitGate>);

impl Drop for ReleaseOnDrop {
  fn drop(&mut self) {
    self.0.release();
  }
}

#[tokio::test]
async fn batch_file_registration_exposes_timestamp_before_ignored_finishes() {
  rspack_watcher::testing::setup_test_fs_accuracy();
  let old_mtime = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let new_mtime = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
  let new_mtime_ms = 1_700_000_000_000;
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();

  let config_dir = root.join("config");
  fs::create_dir_all(&config_dir).expect("create config dir");
  let initial = config_dir.join("initial.txt");
  let first = config_dir.join("item0.txt");
  let second = config_dir.join("item1.txt");
  let staging = root.join("replacement.tmp");

  for file in [&initial, &first, &second] {
    write_with_mtime(file, "original", old_mtime);
  }
  write_with_mtime(&staging, "edited", new_mtime);

  let first_str = first.as_str().to_owned();
  let second_str = second.as_str().to_owned();
  let track_batch = Arc::new(AtomicBool::new(false));
  let first_ignored_calls = Arc::new(AtomicUsize::new(0));
  let second_ignored_calls = Arc::new(AtomicUsize::new(0));
  let second_started = Arc::new(Notify::new());
  let allow_second_finish = ExplicitGate::new();

  let ignored_track_batch = Arc::clone(&track_batch);
  let ignored_first_calls = Arc::clone(&first_ignored_calls);
  let ignored_second_calls = Arc::clone(&second_ignored_calls);
  let ignored_second_started = Arc::clone(&second_started);
  let ignored_allow_second = Arc::clone(&allow_second_finish);
  let ignored_first_match = first_str.clone();
  let ignored_second_match = second_str.clone();
  let ignored = FsWatcherIgnored::Function(Arc::new(move |path: String| {
    let track = Arc::clone(&ignored_track_batch);
    let first_calls = Arc::clone(&ignored_first_calls);
    let second_calls = Arc::clone(&ignored_second_calls);
    let started = Arc::clone(&ignored_second_started);
    let allow = Arc::clone(&ignored_allow_second);
    let first_match = ignored_first_match.clone();
    let second_match = ignored_second_match.clone();
    Box::pin(async move {
      if track.load(Ordering::SeqCst) {
        if path == first_match {
          first_calls.fetch_add(1, Ordering::SeqCst);
        } else if path == second_match {
          second_calls.fetch_add(1, Ordering::SeqCst);
          started.notify_one();
          allow.wait().await;
        }
      }
      false
    })
  }));

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(20),
      ..Default::default()
    },
    ignored,
  );
  let recorder = Recorder::default();

  watch_paths(
    &watcher,
    &recorder,
    (std::slice::from_ref(&initial), &[]),
    (&[], &[]),
  )
  .await;
  tokio::time::sleep(Duration::from_millis(300)).await;
  track_batch.store(true, Ordering::SeqCst);

  let release_gate = ReleaseOnDrop(Arc::clone(&allow_second_finish));
  let added_batch = [first.clone(), second.clone()];
  let empty: [PathBuf; 0] = [];
  let mut watch_fut = watcher.watch(
    (
      added_batch
        .iter()
        .map(intern)
        .collect::<Vec<_>>()
        .into_iter(),
      empty.iter().map(intern).collect::<Vec<_>>().into_iter(),
    ),
    (std::iter::empty(), std::iter::empty()),
    (std::iter::empty(), std::iter::empty()),
    SystemTime::now(),
    Box::new(recorder.clone()),
    Box::new(recorder.clone()),
  );

  tokio::time::timeout(Duration::from_secs(5), second_started.notified())
    .await
    .expect("second item should enter ignored callback");
  assert_eq!(first_ignored_calls.load(Ordering::SeqCst), 1);

  watcher.pause().expect("pause watcher");
  fs::rename(&staging, &first).expect("replace first file");

  let deadline = Instant::now() + Duration::from_secs(5);
  loop {
    let (changed, _) = watcher.peek_aggregated();
    if changed.contains(&first_str) || recorder.contains(&first_str) {
      break;
    }
    assert!(
      Instant::now() < deadline,
      "timed out waiting for mid-batch change on {first_str}"
    );
    tokio::time::sleep(Duration::from_millis(10)).await;
  }

  let (files_mid_batch, _) = watcher.collect_time_info_entries();
  assert!(
    matches!(
      find_entry(&files_mid_batch, &first),
      Some(TimeInfoEntry::Entry { timestamp, .. }) if *timestamp == new_mtime_ms
    ),
    "first file timestamp must already be present while batch is still registering: {files_mid_batch:?}"
  );

  tokio::select! {
    biased;
    _ = &mut watch_fut => panic!("watch finished before ignored gate was released"),
    _ = tokio::task::yield_now() => {}
  }
  assert_eq!(second_ignored_calls.load(Ordering::SeqCst), 1);

  drop(release_gate);
  watch_fut.await;
  assert_eq!(second_ignored_calls.load(Ordering::SeqCst), 1);

  watch_paths(
    &watcher,
    &recorder,
    (&[], &[initial, first, second]),
    (&[], &[]),
  )
  .await;
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn child_context_replaced_by_file_before_watch_never_emits_null_file_timestamp() {
  rspack_watcher::testing::setup_test_fs_accuracy();
  let old_mtime = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let new_mtime = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
  let new_mtime_ms = 1_700_000_000_000;
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();

  let templates = root.join("templates");
  let theme = templates.join("theme");
  fs::create_dir_all(&templates).expect("create templates");
  write_with_mtime(&theme, "compiled-v1", old_mtime);

  let watcher = FsWatcher::new(Default::default(), Default::default());
  let recorder = Recorder::default();
  watch_paths(
    &watcher,
    &recorder,
    (&[], &[]),
    (&[templates.clone(), theme.clone()], &[]),
  )
  .await;

  let (files_before_edit, dirs_before_edit) = watcher.collect_time_info_entries();
  let theme_entries_before = find_all_entries(&files_before_edit, &theme);
  assert!(
    !theme_entries_before.is_empty() && !theme_entries_before.contains(&&TimeInfoEntry::Null),
    "theme replaced by file before watch must not have Null in file_timestamps: {theme_entries_before:?}"
  );
  assert!(find_entry(&dirs_before_edit, &theme).is_some());

  write_with_mtime(&theme, "compiled-v2", new_mtime);
  watcher.trigger_event(&intern(&theme), FsEventKind::Change);

  let deadline = Instant::now() + Duration::from_secs(5);
  loop {
    let (files_after, _) = watcher.collect_time_info_entries();
    let theme_entries = find_all_entries(&files_after, &theme);
    let updated = theme_entries.iter().any(
      |entry| matches!(entry, TimeInfoEntry::Entry { timestamp, .. } if *timestamp == new_mtime_ms),
    );
    if updated {
      assert!(
        !theme_entries.contains(&&TimeInfoEntry::Null),
        "edited theme file must not be clobbered by trailing Null: {theme_entries:?}"
      );
      break;
    }
    assert!(
      Instant::now() < deadline,
      "timed out waiting for updated entry on theme: {theme_entries:?}"
    );
    tokio::time::sleep(Duration::from_millis(15)).await;
  }

  watch_paths(
    &watcher,
    &recorder,
    (&[], &[]),
    (&[], std::slice::from_ref(&theme)),
  )
  .await;
  let (files_unwatched, _) = watcher.collect_time_info_entries();
  assert!(
    matches!(
      find_entry(&files_unwatched, &theme),
      Some(TimeInfoEntry::Entry { timestamp, .. }) if *timestamp == new_mtime_ms
    ),
    "parent context file timestamp must remain after child context unwatch"
  );

  watch_paths(&watcher, &recorder, (&[], &[]), (&[], &[templates])).await;
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn directory_removed_before_registration_finishes_reports_null_timestamps() {
  rspack_watcher::testing::setup_test_fs_accuracy();
  let old_mtime = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let new_mtime = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();

  let entry = root.join("entry.js");
  let optional = root.join("optional");
  let gate_path = root.join("gate");
  write_with_mtime(&entry, "entry-v1", old_mtime);
  fs::create_dir_all(&optional).expect("create optional dir");

  let gate_str = gate_path.as_str().to_owned();
  let gate_calls = Arc::new(AtomicUsize::new(0));
  let gate_started = Arc::new(Notify::new());
  let allow_gate = ExplicitGate::new();

  let ignored_gate_calls = Arc::clone(&gate_calls);
  let ignored_gate_started = Arc::clone(&gate_started);
  let ignored_allow_gate = Arc::clone(&allow_gate);
  let ignored_gate_match = gate_str.clone();
  let ignored = FsWatcherIgnored::Function(Arc::new(move |path: String| {
    let calls = Arc::clone(&ignored_gate_calls);
    let started = Arc::clone(&ignored_gate_started);
    let allow = Arc::clone(&ignored_allow_gate);
    let gate_match = ignored_gate_match.clone();
    Box::pin(async move {
      if path == gate_match {
        calls.fetch_add(1, Ordering::SeqCst);
        started.notify_one();
        allow.wait().await;
      }
      false
    })
  }));

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(20),
      ..Default::default()
    },
    ignored,
  );
  let recorder = Recorder::default();
  let release_gate = ReleaseOnDrop(Arc::clone(&allow_gate));

  let added_files = [entry.clone()];
  let added_dirs = [optional.clone()];
  let added_missing = [optional.clone(), gate_path.clone()];
  let to_iter = |items: &[PathBuf]| items.iter().map(intern).collect::<Vec<_>>().into_iter();
  let mut watch_fut = watcher.watch(
    (to_iter(&added_files), std::iter::empty()),
    (to_iter(&added_dirs), std::iter::empty()),
    (to_iter(&added_missing), std::iter::empty()),
    SystemTime::now(),
    Box::new(recorder.clone()),
    Box::new(recorder.clone()),
  );

  tokio::time::timeout(Duration::from_secs(5), gate_started.notified())
    .await
    .expect("gate path should enter ignored callback");

  fs::remove_dir(&optional).expect("remove optional directory while missing batch is paused");

  tokio::select! {
    biased;
    _ = &mut watch_fut => panic!("watch finished before ignored gate was released"),
    _ = tokio::task::yield_now() => {}
  }
  assert_eq!(gate_calls.load(Ordering::SeqCst), 1);

  drop(release_gate);
  watch_fut.await;
  assert_eq!(gate_calls.load(Ordering::SeqCst), 1);

  let (files_after, dirs_after) = watcher.collect_time_info_entries();
  assert_eq!(
    find_entry(&dirs_after, &optional),
    Some(&TimeInfoEntry::Null),
    "removed optional directory must report Null dir timestamp: {dirs_after:?}"
  );
  let optional_files_after = find_all_entries(&files_after, &optional);
  assert!(
    !optional_files_after.is_empty()
      && optional_files_after
        .iter()
        .all(|entry| matches!(entry, TimeInfoEntry::Null)),
    "removed optional directory must report only Null file timestamps: {optional_files_after:?}"
  );

  write_with_mtime(&entry, "entry-v2", new_mtime);
  watch_paths(&watcher, &recorder, (&[], &[]), (&[], &[])).await;
  tokio::time::sleep(Duration::from_millis(100)).await;

  let (files_idle, dirs_idle) = watcher.collect_time_info_entries();
  assert_eq!(
    find_entry(&dirs_idle, &optional),
    Some(&TimeInfoEntry::Null),
    "removed optional directory must remain Null dir timestamp after idle: {dirs_idle:?}"
  );
  let optional_files_idle = find_all_entries(&files_idle, &optional);
  assert!(
    !optional_files_idle.is_empty()
      && optional_files_idle
        .iter()
        .all(|entry| matches!(entry, TimeInfoEntry::Null)),
    "removed optional directory must remain only Null file timestamps after idle: {optional_files_idle:?}"
  );

  watch_all(
    &watcher,
    &recorder,
    (&[], &[entry]),
    (&[], std::slice::from_ref(&optional)),
    (&[], &[optional.clone(), gate_path]),
  )
  .await;
  watcher.close().await.expect("close watcher");
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn unwatched_symlink_file_removed_from_disk_never_shadows_absent_optional_directory() {
  rspack_watcher::testing::setup_test_fs_accuracy();
  let old_mtime = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let old_mtime_ms = 1_600_000_000_000;
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();

  let templates = root.join("templates");
  let external = root.join("external");
  let link = templates.join("pkg");
  let physical = external.join("theme");
  let logical_theme = link.join("theme");
  fs::create_dir_all(&templates).expect("create templates");
  fs::create_dir_all(&external).expect("create external");
  write_with_mtime(&physical, "theme-v1", old_mtime);
  symlink_dir(&external, &link).expect("symlink external to pkg");

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: false,
      ..Default::default()
    },
    Default::default(),
  );
  let recorder = Recorder::default();

  watch_paths(
    &watcher,
    &recorder,
    (std::slice::from_ref(&logical_theme), &[]),
    (std::slice::from_ref(&templates), &[]),
  )
  .await;

  let (files_initial, _) = watcher.collect_time_info_entries();
  assert!(
    matches!(
      find_entry(&files_initial, &logical_theme),
      Some(TimeInfoEntry::Entry { timestamp, .. }) if *timestamp == old_mtime_ms
    ),
    "initial logical symlink file must report old_mtime: {files_initial:?}"
  );

  watch_paths(
    &watcher,
    &recorder,
    (&[], std::slice::from_ref(&logical_theme)),
    (&[], &[]),
  )
  .await;

  fs::remove_file(&physical).expect("remove physical theme file");

  watch_all(
    &watcher,
    &recorder,
    (&[], &[]),
    (std::slice::from_ref(&logical_theme), &[]),
    (std::slice::from_ref(&logical_theme), &[]),
  )
  .await;

  let (files_after, dirs_after) = watcher.collect_time_info_entries();
  assert_eq!(
    find_entry(&dirs_after, &logical_theme),
    Some(&TimeInfoEntry::Null),
    "absent logical_theme optional directory must report Null in dirs: {dirs_after:?}"
  );
  let theme_entries = find_all_entries(&files_after, &logical_theme);
  assert!(
    !theme_entries.is_empty()
      && theme_entries.last().copied() == Some(&TimeInfoEntry::Null)
      && !theme_entries.contains(&&TimeInfoEntry::ExistenceOnlyTimeEntry),
    "unwatched removed symlink file must end with Null and contain no ExistenceOnlyTimeEntry: {theme_entries:?}"
  );

  watch_all(
    &watcher,
    &recorder,
    (&[], &[]),
    (&[], &[templates, logical_theme.clone()]),
    (&[], &[logical_theme]),
  )
  .await;
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn expanding_child_context_to_parent_preserves_observed_removal_safe_time() {
  rspack_watcher::testing::setup_test_fs_accuracy();
  // The 123 ms fraction gives the watcher 10 ms accuracy. With a wider window,
  // the parent scan can report the child as new and mask a reset of its safe time.
  let old_mtime = UNIX_EPOCH + Duration::from_millis(1_600_000_000_123);
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();

  let parent = root.join("templates");
  let child = parent.join("partials");
  let leaf = child.join("item.txt");
  let missing_leaf = child.join("local.txt");
  fs::create_dir_all(&child).expect("create child directory");
  write_with_mtime(&leaf, "item-v1", old_mtime);

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(20),
      ..Default::default()
    },
    Default::default(),
  );
  let recorder = Recorder::default();

  watch_all(
    &watcher,
    &recorder,
    (&[], &[]),
    (std::slice::from_ref(&child), &[]),
    (std::slice::from_ref(&missing_leaf), &[]),
  )
  .await;
  tokio::time::sleep(Duration::from_millis(50)).await;

  let (files_initial, dirs_initial) = watcher.collect_time_info_entries();
  assert!(
    matches!(
      find_entry(&files_initial, &leaf),
      Some(TimeInfoEntry::Entry { .. })
    ),
    "initial leaf file must be tracked under child: {files_initial:?}"
  );
  let initial_dir_safe_time = match find_entry(&dirs_initial, &child) {
    Some(TimeInfoEntry::OnlySafeTimeEntry { safe_time }) if *safe_time > 0 => *safe_time,
    other => panic!("expected non-zero initial OnlySafeTimeEntry for child, got: {other:?}"),
  };

  let pre_remove_ms = rspack_util::time::current_time();
  let wait_until_ms = initial_dir_safe_time.max(pre_remove_ms);
  while rspack_util::time::current_time() <= wait_until_ms {
    tokio::time::sleep(Duration::from_millis(5)).await;
  }
  recorder.clear();

  let child_str = child.as_str().to_owned();
  let leaf_str = leaf.as_str().to_owned();
  fs::remove_file(&leaf).expect("remove leaf file");
  watcher.trigger_event(&intern(&leaf), FsEventKind::Remove);

  let deadline = Instant::now() + Duration::from_secs(5);
  let before_safe_time = loop {
    let (files, dirs) = watcher.collect_time_info_entries();
    if recorder.contains(&leaf_str)
      && recorder.contains(&child_str)
      && find_entry(&files, &leaf).is_none()
      && let Some(TimeInfoEntry::OnlySafeTimeEntry { safe_time }) = find_entry(&dirs, &child)
      && *safe_time > initial_dir_safe_time
    {
      break *safe_time;
    }
    assert!(
      Instant::now() < deadline,
      "timed out waiting for child safe_time to reflect leaf removal (initial={initial_dir_safe_time}, files={files:?}, dirs={dirs:?})"
    );
    tokio::time::sleep(Duration::from_millis(10)).await;
  };

  watch_paths(
    &watcher,
    &recorder,
    (&[], &[]),
    (std::slice::from_ref(&parent), std::slice::from_ref(&child)),
  )
  .await;

  let (_, dirs_expanded) = watcher.collect_time_info_entries();
  assert!(
    matches!(
      find_entry(&dirs_expanded, &child),
      Some(TimeInfoEntry::OnlySafeTimeEntry { safe_time }) if *safe_time >= before_safe_time
    ),
    "expanding watch from child to parent must preserve removal safe_time >= {before_safe_time}: {dirs_expanded:?}"
  );

  watch_paths(&watcher, &recorder, (&[], &[]), (&[], &[])).await;
  let (_, dirs_followup) = watcher.collect_time_info_entries();
  assert!(
    matches!(
      find_entry(&dirs_followup, &child),
      Some(TimeInfoEntry::OnlySafeTimeEntry { safe_time }) if *safe_time >= before_safe_time
    ),
    "follow-up watch cycle must preserve child removal safe_time >= {before_safe_time}: {dirs_followup:?}"
  );

  watch_all(
    &watcher,
    &recorder,
    (&[], &[]),
    (&[], &[parent]),
    (&[], &[missing_leaf]),
  )
  .await;
  watcher.close().await.expect("close watcher");
}

#[cfg(unix)]
#[tokio::test]
async fn mixed_symlink_and_trailing_slash_watches_preserve_both_directory_keys() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp.path().canonicalize().expect("root").assert_utf8();
  let real = root.join("real");
  let trailing = PathBuf::from(format!("{real}/"));
  let alias = root.join("link");
  fs::create_dir(&real).expect("create real directory");
  symlink_dir(&real, &alias).expect("link directory");

  for (first, second, remaining) in [
    (&alias, &trailing, trailing.as_str()),
    (&trailing, &alias, real.as_str()),
  ] {
    let watcher = FsWatcher::new(
      FsWatcherOptions {
        follow_symlinks: true,
        ..Default::default()
      },
      FsWatcherIgnored::None,
    );
    let recorder = Recorder::default();
    let directory_keys = || {
      let (_, dirs) = watcher.collect_time_info_entries();
      let mut keys = dirs.into_iter().map(|(path, _)| path).collect::<Vec<_>>();
      keys.sort_unstable();
      keys
    };

    watch_paths(
      &watcher,
      &recorder,
      (&[], &[]),
      (&[first.clone(), second.clone()], &[]),
    )
    .await;
    assert_eq!(directory_keys(), [real.as_str(), trailing.as_str()]);

    watch_paths(
      &watcher,
      &recorder,
      (&[], &[]),
      (&[], std::slice::from_ref(first)),
    )
    .await;
    assert_eq!(directory_keys(), [remaining]);
    watcher.close().await.expect("close watcher");
  }
}
