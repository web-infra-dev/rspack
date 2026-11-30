use std::{
  fs,
  path::{Path, PathBuf},
  sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
  },
  time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use rspack_paths::InternedPath;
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

async fn watch_paths(
  watcher: &FsWatcher,
  recorder: &Recorder,
  files: (&[PathBuf], &[PathBuf]),
  dirs: (&[PathBuf], &[PathBuf]),
) {
  let to_iter = |items: &[PathBuf]| items.iter().map(intern).collect::<Vec<_>>().into_iter();
  watcher
    .watch(
      (to_iter(files.0), to_iter(files.1)),
      (to_iter(dirs.0), to_iter(dirs.1)),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;
}

#[tokio::test]
async fn batch_file_registration_exposes_timestamp_before_ignored_finishes() {
  let old_mtime = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let new_mtime = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
  let new_mtime_ms = 1_700_000_000_000;
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp.path().canonicalize().expect("canonicalize");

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

  let first_str = first.to_string_lossy().into_owned();
  let second_str = second.to_string_lossy().into_owned();
  let track_batch = Arc::new(AtomicBool::new(false));
  let first_ignored_calls = Arc::new(AtomicUsize::new(0));
  let second_ignored_calls = Arc::new(AtomicUsize::new(0));
  let second_started = Arc::new(Notify::new());
  let allow_second_finish = Arc::new(Notify::new());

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
          let _ = tokio::time::timeout(Duration::from_secs(5), allow.notified()).await;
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

  let added_batch = [first.clone(), second.clone()];
  let empty: [PathBuf; 0] = [];
  let watch_fut = watcher.watch(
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

  allow_second_finish.notify_one();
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
  let old_mtime = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let new_mtime = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
  let new_mtime_ms = 1_700_000_000_000;
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp.path().canonicalize().expect("canonicalize");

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
