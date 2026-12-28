#![allow(dead_code)]

use std::sync::atomic::AtomicU8;

use helpers::snapshot::{entry, has_file};
use rspack_paths::{InternedPath, Utf8Path as Path, Utf8PathBuf as PathBuf};
use rspack_watcher::{FsWatcher, FsWatcherOptions, TimeInfoEntry};

mod helpers;

macro_rules! e {
  () => {
    (std::iter::empty(), std::iter::empty())
  };
}

macro_rules! f {
  ($($file:expr),*) => {
    (vec![$(InternedPath::from($file)),*].into_iter(), std::iter::empty())
  };
}

macro_rules! h {
  ($options:expr) => {
    h!($options, Default::default())
  };
  ($options:expr, $ignore:expr) => {
    helpers::TestHelper::new(|| FsWatcher::new($options, $ignore))
  };
}

macro_rules! c {
  () => {
    AtomicU8::new(0)
  };
}

macro_rules! add {
  ($c:expr) => {
    $c.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
  };
}

macro_rules! load {
  ($c:expr) => {
    $c.load(std::sync::atomic::Ordering::SeqCst)
  };
}

#[allow(unused_macro_rules)]
macro_rules! watch {
  ($helper:expr, $($files:expr),*) => {
    watch!(files @ $helper, $($files),*)
  };
  ($helper:expr, _, $($dirs:expr),*) => {
    watch!(dirs @ $helper, $($dirs),*)
  };
  ($helper:expr, _, _, $($missing:expr),*) => {
    watch!(missing @ $helper, $($missing),*)
  };

  (files @ $helper:expr, $($files:expr),*) => {
    $helper.watch(f!($($files),*), e!(), e!())
  };
  (dirs @ $helper:expr, $($dirs:expr),*) => {
    $helper.watch(e!(), f!($($dirs),*), e!())
  };
  (missing @ $helper:expr, $($missing:expr),*) => {
    $helper.watch(e!(), e!(), f!($($missing),*))
  };
}

#[test]
fn should_watch_a_single_file() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(1000),
    ..Default::default()
  });

  let rx = watch!(helper, "a");
  helper.file("a");
  // The initial removal of the absent file may arrive in a separate batch.
  helper.wait_for_change(&rx, "a", "a", |entry| {
    matches!(entry, Some(TimeInfoEntry::Entry { .. }))
  });
}

#[test]
fn should_report_registered_files_inside_a_directory_moved_into_place() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(1000),
    ..Default::default()
  });

  std::fs::create_dir(helper.join("parent")).unwrap();

  // All missing probes share `parent` as their deepest existing ancestor.
  // Stage outside that watched subtree, on the same filesystem.
  let staging = tempfile::tempdir_in(helper.join("")).unwrap();
  std::fs::create_dir(staging.path().join("dir")).unwrap();
  std::fs::write(staging.path().join("dir/a.js"), "module.exports = 7;").unwrap();

  let rx = watch!(
    missing @ helper,
    "parent/dir/a",
    "parent/dir/a.js",
    "parent/dir/a.json"
  );

  helper.tick(|| {
    std::fs::rename(staging.path().join("dir"), helper.join("parent/dir")).unwrap();
  });

  let mut reported = false;
  helper.collect_events(
    rx,
    |_, _| {},
    |changes, abort| {
      changes.assert_changed(helper.join("parent/dir/a.js"));
      reported = true;
      *abort = true;
    },
  );
  assert!(
    reported,
    "Expected an aggregate event for the moved-in file"
  );
}

#[tokio::test]
async fn should_report_error_when_watching_after_close() {
  use rspack_watcher::{EventAggregateHandler, EventHandler};

  struct ErrorProbe(std::sync::mpsc::Sender<String>);
  impl EventAggregateHandler for ErrorProbe {
    fn on_event_handle(
      &self,
      _changed_files: rspack_util::fx_hash::FxHashSet<String>,
      _deleted_files: rspack_util::fx_hash::FxHashSet<String>,
    ) {
    }
    fn on_error(&self, error: rspack_error::Error) {
      let _ = self.0.send(error.to_string());
    }
  }

  struct NoopHandler;
  impl EventHandler for NoopHandler {}

  let watcher = FsWatcher::new(FsWatcherOptions::default(), Default::default());
  watcher.close().await.unwrap();

  let (tx, rx) = std::sync::mpsc::channel();
  watcher
    .watch(
      e!(),
      e!(),
      e!(),
      std::time::SystemTime::now(),
      Box::new(ErrorProbe(tx)),
      Box::new(NoopHandler),
    )
    .await;

  let message = rx
    .try_recv()
    .expect("watch on a stopped watcher must be rejected through on_error");
  assert!(message.contains("stopped"), "unexpected message: {message}");
}

fn watch_existing_file(
  helper: &mut helpers::TestHelper,
  name: &str,
) -> std::sync::mpsc::Receiver<helpers::Event> {
  helper.file(name);
  // Include the fixture write in the initial batch so it cannot satisfy the next assertion.
  let rx = helper.watch_since(f!(name), e!(), e!(), std::time::UNIX_EPOCH);
  let path = helper.join(name);
  wait_for_aggregated_ref(&rx, |batch| batch.changed_files.contains(path.as_str()));
  rx
}

#[test]
fn should_emit_remove_when_a_watched_file_is_deleted() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(1000),
    ..Default::default()
  });
  let rx = watch_existing_file(&mut helper, "a");
  std::fs::remove_file(helper.join("a")).unwrap();

  let delete_events = c!();
  let mut received_removal = false;
  helper.collect_events(
    rx,
    |event, _| {
      if let helpers::ChangedEvent::Deleted(_) = event {
        event.assert_path(helper.join("a"));
        add!(delete_events);
      }
    },
    |changes, abort| {
      changes.assert_deleted(helper.join("a"));
      assert!(load!(delete_events) > 0);
      received_removal = true;
      *abort = true;
    },
  );
  assert!(received_removal, "expected an aggregated removal");
}

fn now_millis() -> u64 {
  std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .expect("system clock before UNIX_EPOCH")
    .as_millis() as u64
}

/// Wait for the first aggregated batch accepted by `matches`. Earlier batches
/// (the start-up scan, stale FSEvents) are skipped, not treated as the one
/// under test.
fn wait_for_aggregated(
  helper: &helpers::TestHelper,
  rx: std::sync::mpsc::Receiver<helpers::Event>,
  matches: impl Fn(&helpers::AggregatedEvent) -> bool,
) {
  let seen = c!();
  helper.collect_events(
    rx,
    |_, _| {},
    |batch, abort| {
      if matches(batch) {
        add!(seen);
        *abort = true;
      }
    },
  );
  assert!(load!(seen) > 0, "no matching aggregated event");
}

/// [`wait_for_aggregated`] over a borrowed receiver, for tests that wait on
/// more than one batch.
fn wait_for_aggregated_ref(
  rx: &std::sync::mpsc::Receiver<helpers::Event>,
  matches: impl Fn(&helpers::AggregatedEvent) -> bool,
) {
  let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
  loop {
    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
    match rx.recv_timeout(remaining) {
      Ok(helpers::Event::Aggregated(batch)) if matches(&batch) => return,
      Ok(_) => {}
      Err(_) => panic!("no matching aggregated event"),
    }
  }
}

/// The safe time of a file's `Entry` or a directory's `OnlySafeTimeEntry`.
fn safe_time_of(entry: &TimeInfoEntry) -> u64 {
  match entry {
    TimeInfoEntry::Entry { safe_time, .. } | TimeInfoEntry::OnlySafeTimeEntry { safe_time } => {
      *safe_time
    }
    other => panic!("entry without a safe time: {other:?}"),
  }
}

/// `collectTimeInfoEntries` reports a present file as an `Entry`, a registered
/// file absent on disk and a registered-missing path as `null`, and a context
/// as an `ExistenceOnlyTimeEntry` in `fileTimestamps` plus an
/// `OnlySafeTimeEntry` in `directoryTimestamps` whose safe time is at least
/// that of the files inside it.
#[test]
fn collect_time_info_entries_reports_files_directories_and_absent_paths() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  std::fs::create_dir_all(helper.join("ctx")).unwrap();
  helper.file("ctx/present");
  helper.file("ctx/sibling");

  let _rx = helper.watch(f!("ctx/present", "gone"), f!("ctx"), f!("absent"));
  let (file_timestamps, directory_timestamps) =
    helper.wait_for_files(&["ctx/present", "ctx/sibling"]);

  let present = helper.time_info_entry(&file_timestamps, "ctx/present");
  assert!(
    matches!(present, TimeInfoEntry::Entry { .. }),
    "present file is an Entry: {present:?}"
  );
  assert_eq!(
    *helper.time_info_entry(&file_timestamps, "gone"),
    TimeInfoEntry::Null,
    "absent registered file reads as null"
  );
  assert_eq!(
    *helper.time_info_entry(&file_timestamps, "absent"),
    TimeInfoEntry::Null,
    "registered-missing path reads as null"
  );
  assert_eq!(
    *helper.time_info_entry(&file_timestamps, "ctx"),
    TimeInfoEntry::ExistenceOnlyTimeEntry,
    "a context is existence-only in fileTimestamps"
  );

  let ctx = helper.time_info_entry(&directory_timestamps, "ctx");
  assert!(
    matches!(ctx, TimeInfoEntry::OnlySafeTimeEntry { .. }),
    "context is an OnlySafeTimeEntry: {ctx:?}"
  );
  assert!(
    safe_time_of(ctx) >= safe_time_of(present),
    "context safeTime >= contained file safeTime"
  );
}

/// A watched file that is deleted reads as `null` afterwards instead of keeping
/// its pre-removal time.
#[test]
fn collect_time_info_entries_nulls_a_removed_file() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  helper.file("a");
  helper.file("sibling");

  let rx = watch!(helper, "a");
  helper.wait_for_files(&["a", "sibling"]);

  helper.tick(|| std::fs::remove_file(helper.join("a")).unwrap());
  let removed = helper.join("a");
  wait_for_aggregated(&helper, rx, |batch| {
    batch.deleted_files.contains(removed.as_str())
  });

  assert_eq!(
    *helper.time_info_entry(&helper.collect_time_info_entries().0, "a"),
    TimeInfoEntry::Null,
    "removed file reads as null"
  );
}

/// A registered-missing dependency reads as an `Entry`, with its real mtime,
/// once the watcher has seen it appear — it stays in the missing set until the
/// next compilation re-registers it.
#[test]
fn collect_time_info_entries_reports_a_created_missing_dependency() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });

  helper.file("sibling");
  let rx = helper.watch(e!(), e!(), f!("later"));
  let (files, _) = helper.wait_for_files(&["sibling"]);
  assert_eq!(
    *helper.time_info_entry(&files, "later"),
    TimeInfoEntry::Null,
    "null while absent"
  );

  helper.tick(|| helper.file("later"));
  let created = helper.join("later");
  wait_for_aggregated(&helper, rx, |batch| {
    batch.changed_files.contains(created.as_str())
  });

  let entry = helper
    .time_info_entry(&helper.collect_time_info_entries().0, "later")
    .clone();
  assert!(
    matches!(entry, TimeInfoEntry::Entry { .. }),
    "present once created: {entry:?}"
  );
}

/// Editing a file inside a registered context that is not itself registered
/// does not bump the directory's mtime; the context's safe time must still
/// advance to the observed event (watchpack's `lastWatchEvent`).
#[test]
fn collect_time_info_entries_advances_a_context_for_an_edit_inside_it() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  std::fs::create_dir_all(helper.join("ctx")).unwrap();
  helper.file("ctx/inner");
  // Neither initial mtime should satisfy the live observation floor.
  let past = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
  set_modified(helper.join("ctx/inner"), past).unwrap();
  set_modified(helper.join("ctx"), past).unwrap();

  let rx = helper.watch(e!(), f!("ctx"), e!());
  let (files, _) = helper.wait_for_files(&["ctx/inner"]);
  let TimeInfoEntry::Entry {
    timestamp: before, ..
  } = helper.time_info_entry(&files, "ctx/inner")
  else {
    panic!("initial scan missed ctx/inner");
  };
  let edited_at = now_millis();
  helper.file("ctx/inner");
  helper.wait_for_change(&rx, "ctx/inner", "ctx", |entry| {
    matches!(entry, Some(TimeInfoEntry::Entry { safe_time, accuracy: 0, timestamp })
      if *safe_time >= edited_at && timestamp != before)
  });

  let after = safe_time_of(helper.time_info_entry(&helper.collect_time_info_entries().1, "ctx"));
  assert!(
    after >= edited_at,
    "context safeTime {after} must reach the edit observed at {edited_at}"
  );
}

fn watch_before_replacement(
  helper: &mut helpers::TestHelper,
) -> (std::sync::mpsc::Receiver<helpers::Event>, u64) {
  // Keep the original outside the scan's accuracy window so no initial change
  // for "a" can be processed against the replacement's older mtime.
  let now = std::time::SystemTime::now();
  for (name, age) in [("a", 60), ("staged", 3600)] {
    std::fs::write(helper.join(name), name).expect("write fixture");
    set_modified(helper.join(name), now - std::time::Duration::from_secs(age))
      .expect("age fixture");
  }
  let rx = watch!(helper, "a");
  let (initial, _) = helper.wait_for_files(&["a", "staged"]);
  let TimeInfoEntry::Entry { timestamp, .. } = helper.time_info_entry(&initial, "staged") else {
    panic!("expected the staged file");
  };
  (rx, *timestamp)
}

/// A live event stamps the file safe as of the moment it was observed,
/// whatever mtime the new content carries (watchpack's
/// `setFileTime(initial = false)`): a file swapped for a copy that kept an
/// older mtime must not read as unchanged since the last build.
#[test]
fn collect_time_info_entries_stamps_a_live_event_with_the_observed_time() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  let (rx, replacement) = watch_before_replacement(&mut helper);
  let edited_at = now_millis();
  std::fs::rename(helper.join("staged"), helper.join("a")).unwrap();
  helper.wait_for_change(&rx, "a", "a", |entry| {
    matches!(entry, Some(TimeInfoEntry::Entry { timestamp, .. }) if *timestamp == replacement)
  });

  let entry = helper
    .time_info_entry(&helper.collect_time_info_entries().0, "a")
    .clone();
  let TimeInfoEntry::Entry {
    safe_time,
    timestamp,
    accuracy,
  } = entry
  else {
    panic!("swapped file is an Entry: {entry:?}");
  };
  assert_eq!(timestamp, replacement);
  assert!(
    timestamp + 1_800_000 < edited_at,
    "timestamp {timestamp} carries the swapped-in file's old mtime"
  );
  assert!(
    safe_time >= edited_at,
    "safeTime {safe_time} must reach the event observed at {edited_at}"
  );
  assert_eq!(accuracy, 0, "a live event is exact");
}

/// Retime a file or directory. Unix retimes through a read handle; Windows
/// needs a writable one, and can only open a directory with backup semantics.
fn set_modified(path: impl AsRef<Path>, when: std::time::SystemTime) -> std::io::Result<()> {
  let mut options = std::fs::File::options();
  #[cfg(windows)]
  {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    options.write(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
  }
  #[cfg(not(windows))]
  options.read(true);
  options.open(path.as_ref())?.set_modified(when)
}

/// A registered context absent on disk reads as `null` in both tables.
#[test]
fn collect_time_info_entries_nulls_an_absent_context_in_both_tables() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });

  let _rx = helper.watch(e!(), f!("nowhere"), e!());
  let (file_timestamps, directory_timestamps) = helper.collect_time_info_entries();

  assert_eq!(
    *helper.time_info_entry(&file_timestamps, "nowhere"),
    TimeInfoEntry::Null
  );
  assert_eq!(
    *helper.time_info_entry(&directory_timestamps, "nowhere"),
    TimeInfoEntry::Null
  );
}

/// Moving a context away is one event for the directory, with no removal per
/// file inside it; the files registered inside must still read as `null`, and
/// their stale records must not make the directory read as present.
#[test]
fn collect_time_info_entries_nulls_a_moved_away_context_and_its_files() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  std::fs::create_dir_all(helper.join("ctx")).unwrap();
  helper.file("ctx/inner");
  // A sibling keeps the watch rooted above `ctx`: on Windows the watched
  // directory's own rename is not reported, only its children's.
  helper.file("sibling");
  helper.file("ctx/existing");

  let rx = helper.watch(f!("ctx/inner", "sibling"), f!("ctx"), e!());
  helper.wait_for_files(&["ctx/inner", "ctx/existing"]);

  helper.tick(|| std::fs::rename(helper.join("ctx"), helper.join("ctx.moved")).unwrap());
  let context = helper.join("ctx");
  wait_for_aggregated(&helper, rx, |batch| {
    batch.deleted_files.contains(context.as_str())
  });

  let (file_timestamps, directory_timestamps) = helper.collect_time_info_entries();
  assert_eq!(
    *helper.time_info_entry(&file_timestamps, "ctx/inner"),
    TimeInfoEntry::Null,
    "file inside the moved context reads as null"
  );
  assert_eq!(
    *helper.time_info_entry(&file_timestamps, "ctx"),
    TimeInfoEntry::Null
  );
  assert_eq!(
    *helper.time_info_entry(&directory_timestamps, "ctx"),
    TimeInfoEntry::Null,
    "moved context reads as null"
  );
}

fn edit_while_paused(
  helper: &mut helpers::TestHelper,
) -> std::sync::mpsc::Receiver<helpers::Event> {
  let (rx, replacement) = watch_before_replacement(helper);
  helper.pause();
  let edited = helper.join("a");
  std::fs::rename(helper.join("staged"), &edited).expect("replace paused file");
  helper.wait_for_snapshot(|files, _| {
    matches!(entry(files, &edited), Some(TimeInfoEntry::Entry { timestamp, .. }) if *timestamp == replacement)
  });
  let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
  while !helper.peek_aggregated().0.contains(edited.as_str()) {
    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
    let event = rx
      .recv_timeout(remaining)
      .expect("pending change while paused");
    assert!(
      !matches!(event, helpers::Event::Aggregated(_)),
      "unexpected aggregate while paused"
    );
  }
  rx
}

/// Events that arrive while the watcher is paused are pending, like
/// watchpack's `aggregatedChanges`: `aggregated` reports them without
/// consuming them, so resuming still delivers them as a batch.
#[test]
fn aggregated_reports_the_paused_events_without_consuming_them() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  let rx = edit_while_paused(&mut helper);
  // Individual `change` events still flow while paused; only aggregation stops.
  while let Ok(event) = rx.try_recv() {
    assert!(
      !matches!(event, helpers::Event::Aggregated(_)),
      "a paused watcher delivers no aggregated batch"
    );
  }

  let edited = helper.join("a");
  for _ in 0..2 {
    let (changed, deleted) = helper.peek_aggregated();
    assert!(
      changed.contains(edited.as_str()),
      "the paused-period edit is pending: {changed:?}"
    );
    assert!(deleted.is_empty());
  }

  let rx = helper.watch(e!(), e!(), e!());
  wait_for_aggregated(&helper, rx, |batch| {
    batch.changed_files.contains(edited.as_str())
  });
}

fn has_time_info_entry(
  helper: &helpers::TestHelper,
  entries: &rspack_watcher::TimeInfoEntries,
  name: &str,
) -> bool {
  entry(entries, &helper.join(name)).is_some()
}

/// A file created below a context after the scan is reported from then on,
/// with the live observation's safe time, and drops out again once removed.
#[test]
fn collect_time_info_entries_follows_a_file_created_and_removed_under_a_context() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  std::fs::create_dir_all(helper.join("ctx")).unwrap();
  helper.file("ctx/existing");

  let rx = helper.watch(e!(), f!("ctx"), e!());
  let (files, _) = helper.wait_for_files(&["ctx/existing"]);
  assert!(!has_time_info_entry(&helper, &files, "ctx/later"));

  let created_at = now_millis();
  helper.file("ctx/later");
  helper.wait_for_change(&rx, "ctx/later", "ctx", |entry| {
    matches!(entry, Some(TimeInfoEntry::Entry { .. }))
  });

  let entry = helper
    .time_info_entry(&helper.collect_time_info_entries().0, "ctx/later")
    .clone();
  let TimeInfoEntry::Entry {
    safe_time,
    accuracy,
    ..
  } = entry
  else {
    panic!("created file is an Entry: {entry:?}");
  };
  assert!(
    safe_time >= created_at,
    "live observation: {safe_time} >= {created_at}"
  );
  assert_eq!(accuracy, 0);

  std::fs::remove_file(helper.join("ctx/later")).unwrap();
  helper.wait_for_change(&rx, "ctx/later", "ctx", |entry| entry.is_none());
  assert!(
    !has_time_info_entry(&helper, &helper.collect_time_info_entries().0, "ctx/later"),
    "a removed file below a context is no longer reported"
  );
}

/// A file dependency dropped from the build but still below a registered
/// context stays reported: the context covers it (watchpack's
/// `DirectoryWatcher.files` does not forget it either).
#[test]
fn collect_time_info_entries_keeps_an_unregistered_file_a_context_still_covers() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  std::fs::create_dir_all(helper.join("ctx")).unwrap();
  helper.file("ctx/inner");
  helper.file("ctx/sibling");

  let _rx = helper.watch(f!("ctx/inner"), f!("ctx"), e!());
  helper.wait_for_files(&["ctx/inner", "ctx/sibling"]);
  let _rx = helper.watch(
    (
      std::iter::empty(),
      vec![InternedPath::from("ctx/inner")].into_iter(),
    ),
    e!(),
    e!(),
  );

  let (file_timestamps, _) = helper.collect_time_info_entries();
  let entry = helper.time_info_entry(&file_timestamps, "ctx/inner");
  assert!(
    matches!(entry, TimeInfoEntry::Entry { .. }),
    "still reported through its context: {entry:?}"
  );
}

/// A directory moved into a context arrives as one event; what it already
/// contains is reported too, as watchpack's nested `DirectoryWatcher` scan
/// would.
#[test]
fn collect_time_info_entries_scans_a_directory_moved_into_a_context() {
  let mut helper = h!(FsWatcherOptions {
    aggregate_timeout: Some(100),
    ..Default::default()
  });
  std::fs::create_dir_all(helper.join("ctx")).unwrap();
  std::fs::create_dir_all(helper.join("outside/nested")).unwrap();
  helper.file("outside/nested/deep");
  helper.file("sibling");
  helper.file("ctx/existing");

  let rx = helper.watch(f!("sibling"), f!("ctx"), e!());
  helper.wait_for_files(&["ctx/existing"]);

  std::fs::rename(helper.join("outside"), helper.join("ctx/moved")).unwrap();
  helper.wait_for_change(&rx, "ctx/moved", "ctx", |item| {
    matches!(item, Some(TimeInfoEntry::ExistenceOnlyTimeEntry))
  });
  let (file_timestamps, directory_timestamps) = helper.wait_for_snapshot(|files, dirs| {
    has_file(files, &helper.join("ctx/moved/nested/deep"))
      && matches!(
        entry(dirs, &helper.join("ctx/moved/nested")),
        Some(TimeInfoEntry::OnlySafeTimeEntry { .. })
      )
  });
  let deep = helper.time_info_entry(&file_timestamps, "ctx/moved/nested/deep");
  assert!(
    matches!(deep, TimeInfoEntry::Entry { .. }),
    "a file inside the moved-in directory is reported: {deep:?}"
  );
  let nested = helper.time_info_entry(&directory_timestamps, "ctx/moved/nested");
  assert!(
    matches!(nested, TimeInfoEntry::OnlySafeTimeEntry { .. }),
    "its subdirectory is reported: {nested:?}"
  );
}

#[path = "watcher/contexts.rs"]
mod contexts;
#[path = "watcher/subscriptions.rs"]
mod subscriptions;
