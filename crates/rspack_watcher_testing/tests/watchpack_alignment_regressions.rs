#[allow(dead_code)]
mod accuracy;
mod watchpack_events;

use std::{
  fs,
  sync::Arc,
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
use rspack_watcher::{FsEventKind, FsWatcher, FsWatcherIgnored, FsWatcherOptions, TimeInfoEntry};
use tokio::{sync::Notify, time::sleep};
use watchpack_events::{RecordedEvents, RecordedRawKind, RecordingHandler, wait_until};

fn intern(path: impl AsRef<Path>) -> InternedPath {
  InternedPath::from(path.as_ref())
}

fn set_aged(path: &Path) {
  accuracy::set_modified(&intern(path), SystemTime::now() - Duration::from_secs(60));
}

fn new_watcher(aggregate_timeout: u32, ignored: FsWatcherIgnored) -> FsWatcher {
  rspack_watcher::testing::setup_test_fs_accuracy();
  FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(aggregate_timeout),
      ..Default::default()
    },
    ignored,
  )
}

fn assert_replacement_cycles(raw: &[RecordedRawKind]) {
  use RecordedRawKind::{Change, ContextRemove, Remove};
  let expected = [Remove, ContextRemove, Change];
  assert!(
    !raw.is_empty() && raw.chunks(expected.len()).all(|chunk| chunk == expected),
    "expected complete replacement notifications, got {raw:?}"
  );
}

impl RecordingHandler {
  async fn wait_for_replacement(&self, parent: &str, target: &str) -> Vec<RecordedRawKind> {
    use RecordedRawKind::{Change, Remove};

    wait_until(
      || {
        let rec = self.events();
        let raw = rec.raw_for(target);
        rec.last_aggregate(parent) == Some(FsEventKind::Change)
          && rec.last_aggregate(target) == Some(FsEventKind::Change)
          && raw.contains(&Remove)
          && raw.last() == Some(&Change)
      },
      "replacement reported for the target and its parent",
    )
    .await;

    let mut raw = self.snapshot().raw_for(target);
    raw.dedup();
    raw
  }

  async fn wait_for_raw_sequence(&self, path: &Path, expected: &[RecordedRawKind]) {
    let label = format!("{expected:?} for {path}");
    wait_until(
      || {
        let rec = self.events();
        let mut kinds = rec.raw_for(path.as_str());
        // Multiple native notifications can describe the same change.
        kinds.dedup();
        assert!(
          expected.starts_with(&kinds),
          "expected {label}, got {kinds:?}"
        );
        kinds == expected
      },
      &label,
    )
    .await;
  }
}

#[tokio::test]
async fn renamed_old_mtime_file_into_missing_during_initial_scan_emits_change_and_live_safe_time() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let dir = root.join("src");
  fs::create_dir(&dir).expect("create src");
  let gate = dir.join("gate");
  let file = dir.join("child.js");
  let staged = root.join("staged");
  let marker = dir.join("ready.js");
  for p in [&gate, &staged, &marker] {
    fs::write(p, "0").expect("write seed file");
    set_aged(p);
  }
  set_aged(&dir);

  let entered = Arc::new(Notify::new());
  let release = Arc::new(Notify::new());
  let entered_cb = Arc::clone(&entered);
  let release_cb = Arc::clone(&release);
  let ignored = FsWatcherIgnored::Function(Arc::new(move |p: String| {
    let entered = Arc::clone(&entered_cb);
    let release = Arc::clone(&release_cb);
    Box::pin(async move {
      if Path::new(&p).ends_with("gate") {
        entered.notify_one();
        release.notified().await;
        return true;
      }
      false
    })
  }));

  let recorder = RecordingHandler::default();
  let watcher = new_watcher(30, ignored);
  let watch = watcher.watch(
    (std::iter::once(intern(&marker)), std::iter::empty()),
    (std::iter::empty(), std::iter::empty()),
    (std::iter::once(intern(&file)), std::iter::empty()),
    SystemTime::now(),
    Box::new(recorder.clone()),
    Box::new(recorder.clone()),
  );

  tokio::time::timeout(Duration::from_secs(5), entered.notified())
    .await
    .expect("initial scan should reach ignored gate");
  fs::rename(&staged, &file).expect("rename aged file into missing target");
  sleep(Duration::from_millis(450)).await;
  release.notify_one();
  watch.await;

  let file_str = file.as_str();
  wait_until(
    || {
      let rec = recorder.events();
      rec.raw_for(file_str).contains(&RecordedRawKind::Change)
        && rec.last_aggregate(file_str) == Some(FsEventKind::Change)
    },
    "raw and aggregated change for renamed aged file during initial scan",
  )
  .await;

  let (files, _) = watcher.collect_time_info_entries();
  let entry = files
    .into_iter()
    .find(|(p, _)| p == file_str)
    .map(|(_, entry)| entry)
    .expect("snapshot should include child.js");
  match entry {
    TimeInfoEntry::Entry {
      safe_time,
      timestamp,
      ..
    } => assert!(
      safe_time.saturating_sub(timestamp) > 30_000,
      "expected live safe_time > timestamp + 30s, got safe_time={safe_time}, timestamp={timestamp}"
    ),
    other => panic!("expected Entry for child.js, got {other:?}"),
  }

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn ignored_file_edit_does_not_mark_directory_outdated_on_attach() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let dir = root.join("src");
  fs::create_dir(&dir).expect("create src");
  let gate = dir.join("gate");
  let marker = dir.join("ready.js");
  for p in [&gate, &marker] {
    fs::write(p, "0").expect("write seed file");
    set_aged(p);
  }
  set_aged(&dir);

  let ignored = FsWatcherIgnored::Function(Arc::new(|p: String| {
    Box::pin(async move { Path::new(&p).ends_with("gate") })
  }));

  let recorder = RecordingHandler::default();
  let watcher = new_watcher(30, ignored);
  watcher
    .watch(
      (std::iter::once(intern(&marker)), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  sleep(Duration::from_millis(200)).await;
  let since = SystemTime::now();
  sleep(Duration::from_millis(50)).await;
  fs::write(&gate, "changed").expect("edit ignored gate file");
  sleep(Duration::from_millis(300)).await;
  recorder.clear();

  watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (std::iter::once(intern(&dir)), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      since,
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;
  sleep(Duration::from_millis(500)).await;
  assert_eq!(
    recorder.snapshot(),
    RecordedEvents::default(),
    "editing an ignored file must not mark its directory outdated on attach"
  );

  fs::write(&marker, "1").expect("touch marker");
  let marker_str = marker.as_str();
  wait_until(
    || recorder.events().last_aggregate(marker_str) == Some(FsEventKind::Change),
    "marker change notification",
  )
  .await;

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn missing_existing_directory_does_not_watch_nested_files_or_leak_snapshot() {
  use notify::{Event, EventKind, RecursiveMode, event::ModifyKind};
  use rspack_watcher::testing::DirectoryAnalyzer;

  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let dir = root.join("src");
  let nested = dir.join("nested");
  let deep = nested.join("deep.js");
  let marker = root.join("ready.js");
  fs::create_dir_all(&nested).expect("create src/nested");
  fs::write(&deep, "0").expect("write deep.js");
  fs::write(&marker, "0").expect("write ready.js");
  set_aged(&deep);
  set_aged(&nested);
  set_aged(&dir);
  set_aged(&marker);

  let mut analyzer = DirectoryAnalyzer::default();
  analyzer
    .update(
      (vec![intern(&marker)], vec![]),
      Default::default(),
      (vec![intern(&dir)], vec![]),
    )
    .await
    .expect("register existing directory as missing");
  analyzer.scan(SystemTime::now());
  analyzer
    .update(Default::default(), Default::default(), Default::default())
    .await
    .expect("finish initial scan");
  assert_eq!(
    analyzer.analyze(),
    [(intern(&root), RecursiveMode::NonRecursive)]
  );

  // The analyzer processes entry stats in order. Only the marker may produce an event.
  for path in [&deep, &marker] {
    fs::write(path, "1").expect("edit fixture");
    analyzer.on_native_event(
      Event::new(EventKind::Modify(ModifyKind::Any)).add_path(path.as_std_path().to_path_buf()),
    );
  }
  let batch = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
    .await
    .expect("marker change notification");
  let expected = [(intern(&marker), FsEventKind::Change)];
  assert_eq!(batch.raw, expected);
  assert_eq!(batch.dependencies, expected);
  assert_eq!(batch.context_removal, None);

  let (files, _) = analyzer.collect_time_info_entries();
  assert!(
    files
      .iter()
      .any(|(p, entry)| p == dir.as_str() && *entry == TimeInfoEntry::ExistenceOnlyTimeEntry),
    "the missing subscription should only track the existence of {dir}: {files:?}"
  );
  let deep_str = deep.as_str();
  assert!(
    !files.iter().any(|(p, _)| p == deep_str),
    "snapshot must not leak nested file {deep_str} for missing-registered directory"
  );
}

#[tokio::test]
async fn missing_path_type_changes_emit_remove_then_change() {
  use RecordedRawKind::{Change, Remove};

  rspack_watcher::testing::setup_test_fs_accuracy();
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let src = root.join("src");
  fs::create_dir(&src).expect("create src");
  let config_dir_to_file = src.join("config_dir_to_file");
  let config_file_to_dir = src.join("config_file_to_dir");
  let staged = root.join("staged");
  let marker = src.join("ready.js");
  fs::write(&staged, "aged").expect("write staged");
  fs::write(&marker, "0").expect("write ready.js");
  set_aged(&staged);
  set_aged(&marker);
  set_aged(&src);

  let recorder = RecordingHandler::default();
  let watcher = FsWatcher::new(Default::default(), FsWatcherIgnored::None);
  watcher
    .watch(
      (std::iter::once(intern(&marker)), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (
        [intern(&config_dir_to_file), intern(&config_file_to_dir)].into_iter(),
        std::iter::empty(),
      ),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  // 1. Directory -> aged renamed file.
  fs::create_dir(&config_dir_to_file).expect("create config dir");
  recorder
    .wait_for_raw_sequence(&config_dir_to_file, &[Change])
    .await;

  fs::remove_dir(&config_dir_to_file).expect("remove config dir");
  fs::rename(&staged, &config_dir_to_file).expect("rename aged file into config path");
  recorder
    .wait_for_raw_sequence(&config_dir_to_file, &[Change, Remove, Change])
    .await;
  let (files, _) = watcher.collect_time_info_entries();
  assert!(
    matches!(
      files
        .iter()
        .find(|(p, _)| p == config_dir_to_file.as_str())
        .map(|(_, e)| e),
      Some(TimeInfoEntry::Entry { .. })
    ),
    "dir->file swap snapshot must record file Entry, got {files:?}"
  );

  // 2. File -> directory.
  fs::write(&config_file_to_dir, "0").expect("create config file");
  recorder
    .wait_for_raw_sequence(&config_file_to_dir, &[Change])
    .await;

  fs::remove_file(&config_file_to_dir).expect("remove config file");
  fs::create_dir(&config_file_to_dir).expect("create config dir");
  recorder
    .wait_for_raw_sequence(&config_file_to_dir, &[Change, Remove, Change])
    .await;
  let (files, _) = watcher.collect_time_info_entries();
  assert!(
    matches!(
      files
        .iter()
        .find(|(p, _)| p == config_file_to_dir.as_str())
        .map(|(_, e)| e),
      Some(TimeInfoEntry::ExistenceOnlyTimeEntry)
    ),
    "file->dir swap snapshot must record ExistenceOnlyTimeEntry, got {files:?}"
  );

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn injected_virtual_file_removal_notifies_watched_directory() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let src = root.join("src");
  fs::create_dir(&src).expect("create src");
  let marker = root.join("ready.js");
  fs::write(&marker, "0").expect("write ready.js");
  set_aged(&marker);
  set_aged(&src);

  let recorder = RecordingHandler::default();
  let watcher = new_watcher(30, FsWatcherIgnored::None);
  watcher
    .watch(
      (std::iter::once(intern(&marker)), std::iter::empty()),
      (std::iter::once(intern(&src)), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  sleep(Duration::from_millis(100)).await;
  recorder.clear();

  let virtual_file = src.join("virtual.js");
  watcher.trigger_event(&intern(&virtual_file), FsEventKind::Remove);

  let src_str = src.as_str();
  let virtual_str = virtual_file.as_str();
  wait_until(
    || {
      let rec = recorder.events();
      rec
        .raw_for(virtual_str)
        .contains(&RecordedRawKind::ContextRemove)
        && rec.last_aggregate(src_str) == Some(FsEventKind::Change)
    },
    "context removal and directory change for injected virtual file removal",
  )
  .await;

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn file_replaced_by_aged_dir_with_parent_dir_watched_preserves_context_remove_order() {
  for direct in [true, false] {
    let tmp = tempfile::tempdir().expect("create tempdir");
    let root = tmp
      .path()
      .canonicalize()
      .expect("canonicalize tempdir")
      .assert_utf8();
    let src = root.join("src");
    let target = src.join("config");
    let stage = root.join("staged");
    let marker = root.join("ready.js");
    fs::create_dir(&src).expect("create src");
    fs::create_dir(&stage).expect("create staged dir");
    fs::write(&marker, "0").expect("write ready.js");
    if direct {
      fs::write(&target, "old").expect("write initial target file");
      set_aged(&target);
    }
    set_aged(&stage);
    set_aged(&marker);
    set_aged(&src);

    let recorder = RecordingHandler::default();
    let watcher = FsWatcher::new(
      FsWatcherOptions {
        aggregate_timeout: Some(150),
        ..Default::default()
      },
      FsWatcherIgnored::None,
    );
    watcher
      .watch(
        (
          std::iter::once(intern(&marker)).chain(direct.then(|| intern(&target))),
          std::iter::empty(),
        ),
        (std::iter::once(intern(&src)), std::iter::empty()),
        (
          (!direct).then(|| intern(&target)).into_iter(),
          std::iter::empty(),
        ),
        SystemTime::now(),
        Box::new(recorder.clone()),
        Box::new(recorder.clone()),
      )
      .await;

    let target_str = target.as_str();
    let src_str = src.as_str();
    if !direct {
      fs::write(&target, "old").expect("create target file for missing mode");
      wait_until(
        || {
          let rec = recorder.events();
          rec.last_aggregate(target_str) == Some(FsEventKind::Change)
            && rec.last_aggregate(src_str) == Some(FsEventKind::Change)
        },
        "initial missing target file creation",
      )
      .await;
    } else {
      sleep(Duration::from_millis(150)).await;
    }
    recorder.clear();

    fs::remove_file(&target).expect("remove target file");
    fs::rename(&stage, &target).expect("rename aged directory into target path");

    let raw = recorder.wait_for_replacement(src_str, target_str).await;
    assert_replacement_cycles(&raw);

    let (files, _) = watcher.collect_time_info_entries();
    assert!(
      matches!(
        files.iter().find(|(p, _)| p == target_str).map(|(_, e)| e),
        Some(TimeInfoEntry::ExistenceOnlyTimeEntry)
      ),
      "direct={direct}: expected ExistenceOnlyTimeEntry snapshot, got {files:?}"
    );

    watcher.close().await.expect("close watcher");
  }
}

#[tokio::test]
async fn dir_replaced_by_aged_dir_with_parent_dir_watched_ends_with_change() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let src = root.join("src");
  let target = src.join("config");
  let stage = root.join("staged");
  let marker = root.join("ready.js");
  fs::create_dir_all(&target).expect("create initial target dir");
  fs::create_dir(&stage).expect("create staged dir");
  fs::write(&marker, "0").expect("write ready.js");
  set_aged(&target);
  set_aged(&stage);
  set_aged(&marker);
  set_aged(&src);

  let recorder = RecordingHandler::default();
  let watcher = new_watcher(100, FsWatcherIgnored::None);
  watcher
    .watch(
      (
        [intern(&marker), intern(&target)].into_iter(),
        std::iter::empty(),
      ),
      (std::iter::once(intern(&src)), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;

  // Allow any initial directory birthtime aggregate to flush before triggering the swap.
  sleep(Duration::from_millis(350)).await;
  wait_until(
    || {
      let (changed, deleted) = watcher.peek_aggregated();
      changed.is_empty() && deleted.is_empty()
    },
    "initial aggregate to settle",
  )
  .await;
  recorder.clear();

  fs::remove_dir(&target).expect("remove target dir");
  fs::rename(&stage, &target).expect("rename aged directory into target path");

  let target_str = target.as_str();
  let src_str = src.as_str();
  let raw = recorder.wait_for_replacement(src_str, target_str).await;
  // Windows can report a change to the old directory before its removal.
  assert_replacement_cycles(raw.strip_prefix(&[RecordedRawKind::Change]).unwrap_or(&raw));

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn a_replacement_keeps_the_removal_seen_before_the_parent_stat() {
  use std::sync::atomic::{AtomicBool, Ordering};

  use notify::{
    Event, EventKind,
    event::{CreateKind, DataChange, ModifyKind, RemoveKind},
  };
  use rspack_watcher::{
    FsEventKind::{Change, Create, Remove},
    testing::DirectoryAnalyzer,
  };

  let temp = tempfile::tempdir().expect("create fixture");
  let root = temp
    .path()
    .canonicalize()
    .expect("resolve fixture")
    .assert_utf8();
  let parent = intern(root.join("parent"));
  let child = intern(parent.join("child"));
  let stage = intern(root.join("stage"));
  fs::create_dir_all(&child).expect("create child");
  fs::create_dir(&stage).expect("create replacement");
  let old = SystemTime::now() - Duration::from_secs(60);
  accuracy::set_modified(&stage, old);

  let armed = Arc::new(AtomicBool::new(false));
  let release = Arc::new(Notify::new());
  let ignored = FsWatcherIgnored::Function(Arc::new({
    let armed = Arc::clone(&armed);
    let release = Arc::clone(&release);
    let child = child.clone();
    move |path| {
      let pause = path == child.as_str() && armed.swap(false, Ordering::SeqCst);
      let release = Arc::clone(&release);
      Box::pin(async move {
        if pause {
          release.notified().await;
        }
        false
      })
    }
  }));
  let mut analyzer = DirectoryAnalyzer::with_options(ignored, false);
  analyzer
    .register_and_scan_context(parent.clone(), SystemTime::now())
    .await
    .expect("scan parent");
  analyzer
    .update(
      (vec![child.clone()], vec![]),
      Default::default(),
      Default::default(),
    )
    .await
    .expect("watch child as an entry");
  let event = |kind| Event::new(kind).add_path(child.as_std_path().to_owned());
  let watching_child = |a: &DirectoryAnalyzer| a.analyze().iter().any(|(path, _)| path == &child);
  assert!(watching_child(&analyzer));

  // Establish a reported mtime before replacing the directory with the same mtime.
  accuracy::set_modified(&child, old);
  analyzer.on_native_event(event(EventKind::Modify(ModifyKind::Data(DataChange::Any))));
  let initial = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
    .await
    .expect("report child mtime");
  assert!(initial.dependencies.contains(&(child.clone(), Change)));

  armed.store(true, Ordering::SeqCst);
  fs::remove_dir(&child).expect("remove child");
  analyzer.on_native_event(event(EventKind::Remove(RemoveKind::Folder)));
  wait_until(
    || !watching_child(&analyzer),
    "child observes removal while the parent is checking it",
  )
  .await;
  fs::rename(&stage, &child).expect("replace child before parent stat");
  release.notify_one();

  // The analyzer processes the marker after the outstanding entry stat.
  let marker = parent.join("marker.js");
  fs::write(&marker, "").expect("write marker");
  analyzer.on_native_event(
    Event::new(EventKind::Create(CreateKind::File)).add_path(marker.as_std_path().to_owned()),
  );
  let mut raw = Vec::new();
  let mut dependencies = Vec::new();
  let mut context_removals = Vec::new();
  tokio::time::timeout(Duration::from_secs(5), async {
    loop {
      let batch = analyzer.next_event_batch().await;
      if batch.raw == [(intern(&marker), Create)] {
        break;
      }
      raw.extend(batch.raw);
      context_removals.extend(batch.context_removal);
      dependencies.extend(batch.dependencies);
    }
  })
  .await
  .expect("receive marker after replacement");
  assert_eq!(raw, [(child.clone(), Remove), (child.clone(), Create)]);
  assert_eq!(context_removals, std::slice::from_ref(&child));
  assert!(dependencies.contains(&(child.clone(), Create)));
  assert!(dependencies.contains(&(parent, Change)));
  assert!(watching_child(&analyzer));
}
