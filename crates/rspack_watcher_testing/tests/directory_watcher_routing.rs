use std::{
  fs,
  sync::{Arc, Mutex},
  time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path, Utf8PathBuf as PathBuf};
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

fn with_trailing_slash(path: &Path) -> PathBuf {
  PathBuf::from(format!("{path}/"))
}

fn write_file_with_mtime(path: &Path, mtime: SystemTime) {
  fs::File::create(path)
    .expect("create file")
    .set_modified(mtime)
    .expect("set mtime");
}

async fn apply_watch(watcher: &FsWatcher, recorder: &EventRecorder, update: WatchUpdate<'_>) {
  let to_iter = |paths: &[&Path]| paths.iter().map(intern).collect::<Vec<_>>().into_iter();
  watcher
    .watch(
      (to_iter(update.files_added), to_iter(update.files_removed)),
      (to_iter(update.dirs_added), to_iter(update.dirs_removed)),
      (
        to_iter(update.missing_added),
        to_iter(update.missing_removed),
      ),
      SystemTime::now(),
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

#[test]
fn normalize_dir_path_and_watcher_manager_subscriptions() {
  let pairs = if cfg!(unix) {
    "/=/ ///=/ /\\=/\\ /a/b=/a/b /a/b/=/a/b /a/b///=/a/b /a/b\\=/a/b\\"
  } else {
    "/=/ ///=/ /\\=/ \\/=/ ///\\=/ /a/b=/a/b /a/b/=/a/b /a/b///=/a/b C:\\=C:\\ C:\\\\=C:\\ C:/=C:/ C:\\a\\=C:\\a C:/a/=C:/a"
  };
  for (input, expected) in pairs
    .split(' ')
    .map(|pair| pair.split_once('=').expect("pair"))
  {
    assert_eq!(
      normalize_dir_path(&intern(input)),
      intern(expected),
      "{input}"
    );
  }

  let manager = WatcherManager::default();
  let file_kind = WatcherSubKind::File;
  let (parent, child, child_slash) = (intern("/s"), intern("/s/a"), intern("/s/a/"));
  assert!(manager.watch_file(&intern("/"), file_kind, 1).is_none());
  assert_eq!(
    manager.watch_file(&child, file_kind, 1),
    Some(parent.clone())
  );
  assert!(manager.contains_dir(&parent));
  assert!(!manager.is_nested_watching(&parent));
  assert_eq!(manager.watch_directory(&child_slash, 2), child);
  assert!(manager.is_nested_watching(&child));
  assert_eq!(
    manager.logical_directories(&child),
    std::slice::from_ref(&child_slash)
  );
  if child_slash != child {
    manager.watch_directory(&child, 3);
    assert_eq!(manager.logical_directories(&child).len(), 2);
    manager.unwatch_directory(&child);
  }
  manager.unwatch_directory(&child_slash);
  assert!(!manager.contains_dir(&child));
  assert_eq!(manager.dir_count_for_testing(), 1);
  manager.unwatch_file(&child, file_kind);
  assert_eq!(manager.dir_count_for_testing(), 0);
}

#[test]
fn directory_watcher_time_records_and_removed_times_cap() {
  let now = SystemTime::now();
  let earlier = now - Duration::from_secs(3600);
  let mut dw = DirNode::new_for_testing(intern("/r"));
  let (child_file, subdir_slash, subdir_norm) = (intern("/r/c"), intern("/r/d/"), intern("/r/d"));

  assert!(dw.set_file_time(&child_file, earlier, true, false));
  assert!(dw.insert_context_file_for_testing(child_file.clone()));
  assert!(!dw.set_file_time(&child_file, earlier, false, false));
  assert!(dw.set_directory(&subdir_slash, earlier, Some(earlier), true, false));
  assert!(!dw.set_directory(&intern("/r"), earlier, None, true, false));
  assert!(dw.set_missing_for_testing(&child_file, false));
  assert!(dw.removed_times_contains(&child_file));
  assert!(dw.set_file_time(&child_file, now, false, false));
  assert!(!dw.removed_times_contains(&child_file));
  assert!(dw.directory_safe_times_contains(&subdir_norm));
  assert_eq!(dw.on_directory_removed_for_testing(), [subdir_norm]);
  assert!(!dw.exists_on_disk());

  dw.insert_removed_time_for_testing(intern("/r/old"), 0);
  for index in 0..1025 {
    let path = intern(format!("/r/f{index}"));
    assert!(dw.set_file_time(&path, now, false, false));
    assert!(dw.set_missing_for_testing(&path, false));
    if index == 1023 {
      assert_eq!(dw.removed_times_len(), 1024);
    }
  }
  assert_eq!(dw.removed_times_len(), 1);
  assert!(!dw.removed_times_contains(&intern("/r/old")));
}

#[tokio::test]
async fn directory_watcher_routing_and_missing_directories() {
  let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let watcher = FsWatcher::new(Default::default(), Default::default());
  let recorder = EventRecorder::default();

  let [a1, m1, a2, m2] = ["a1", "a1/m", "a2", "a2/m"].map(|rel| root.join(rel));
  let [parent_dir, child_dir, out_dir, gen_dir, pre_dir] =
    ["p", "p/c", "out", "out/gen", "gd0"].map(|rel| root.join(rel));
  let [manifest, existing_miss, sentinel, item, sub_dir] =
    ["m", "x", "s", "i", "sub"].map(|rel| out_dir.join(rel));
  for dir in [&a1, &a2, &child_dir, &out_dir, &pre_dir] {
    fs::create_dir_all(dir).expect("create dir");
  }
  for file in [
    &m1,
    &m2,
    &manifest,
    &existing_miss,
    &sentinel,
    &item,
    &sub_dir,
  ] {
    write_file_with_mtime(file, old);
  }
  let (a2_slash, child_slash) = (with_trailing_slash(&a2), with_trailing_slash(&child_dir));

  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      dirs_added: &[&a1, &a2_slash],
      ..Default::default()
    },
  )
  .await;
  assert!(time_info_state(&watcher, &a2_slash).1);
  assert!(time_info_state(&watcher, &m1).0.is_some());
  assert!(time_info_state(&watcher, &m2).0.is_some());

  fs::remove_file(&m1).expect("remove m1");
  fs::remove_file(&m2).expect("remove m2");
  wait_until(|| {
    time_info_state(&watcher, &m1).0.is_none()
      && time_info_state(&watcher, &m2).0.is_none()
      && recorder.has_changed(&a2_slash)
  })
  .await;
  assert!(time_info_state(&watcher, &a2_slash).1);
  assert!(directory_watcher_has_no_files(&watcher, &intern(&a1)));
  assert!(directory_watcher_has_no_files(&watcher, &intern(&a2)));

  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      dirs_added: &[&parent_dir, &child_slash],
      dirs_removed: &[&a1, &a2_slash],
      ..Default::default()
    },
  )
  .await;
  tokio::time::sleep(Duration::from_millis(120)).await;
  assert_eq!(watcher_counts(&watcher).0, 2);

  recorder.clear();
  fs::remove_dir(&child_dir).expect("remove child_dir");
  watcher.trigger_event(&intern(&child_dir), FsEventKind::Remove);
  wait_until(|| recorder.has_changed(&parent_dir)).await;
  tokio::time::sleep(Duration::from_millis(80)).await;
  assert!(!recorder.has_changed(&child_slash));

  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      files_added: &[&manifest, &sentinel],
      dirs_added: &[&out_dir],
      dirs_removed: &[&parent_dir, &child_slash],
      missing_added: &[&existing_miss, &gen_dir, &pre_dir],
      ..Default::default()
    },
  )
  .await;
  wait_until(|| {
    time_info_state(&watcher, &existing_miss).0.is_some()
      && time_info_state(&watcher, &pre_dir).1
      && !time_info_state(&watcher, &gen_dir).1
  })
  .await;

  // #50: creating a missing directory marks it existing and survives unwatching its parent.
  fs::create_dir(&gen_dir).expect("create gen_dir");
  watcher.trigger_event(&intern(&gen_dir), FsEventKind::Change);
  wait_until(|| time_info_state(&watcher, &gen_dir).1).await;

  // #52: watching and unwatching parent `root` preserves pre-existing missing dir `pre_dir`.
  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      dirs_added: &[&root],
      dirs_removed: &[&out_dir],
      ..Default::default()
    },
  )
  .await;
  assert!(time_info_state(&watcher, &existing_miss).0.is_some());
  assert!(time_info_state(&watcher, &gen_dir).1);
  assert!(time_info_state(&watcher, &pre_dir).1);

  // #53: an aged directory event with unchanged mtime (e.g. unchanged chmod) is suppressed.
  #[cfg(unix)]
  {
    write_file_with_mtime(&sentinel, old + Duration::from_secs(30));
    watcher.trigger_event(&intern(&sentinel), FsEventKind::Change);
    wait_until(|| recorder.has_changed(&sentinel)).await;
    recorder.clear();

    fs::File::open(&gen_dir)
      .expect("open gen_dir")
      .set_modified(old)
      .expect("set gen_dir mtime");
    watcher.trigger_event(&intern(&gen_dir), FsEventKind::Change);
    wait_until(|| recorder.has_changed(&gen_dir)).await;
    recorder.clear();
    watcher.trigger_event(&intern(&gen_dir), FsEventKind::Change);
  }
  write_file_with_mtime(&sentinel, old + Duration::from_secs(60));
  watcher.trigger_event(&intern(&manifest), FsEventKind::Change);
  watcher.trigger_event(&intern(&sentinel), FsEventKind::Change);
  wait_until(|| recorder.has_changed(&sentinel)).await;
  assert!(!recorder.has_changed(&manifest));
  #[cfg(unix)]
  assert!(!recorder.has_changed(&gen_dir));

  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      files_removed: &[&manifest, &sentinel],
      dirs_added: &[&out_dir],
      dirs_removed: &[&root],
      missing_added: &[&item],
      missing_removed: &[&existing_miss, &gen_dir],
      ..Default::default()
    },
  )
  .await;
  assert!(time_info_state(&watcher, &pre_dir).1);

  for dir in [&item, &sub_dir] {
    fs::remove_file(dir).expect("remove file");
    fs::create_dir(dir).expect("create dir");
    watcher.trigger_event(&intern(dir), FsEventKind::Change);
  }
  wait_until(|| time_info_state(&watcher, &item).1 && time_info_state(&watcher, &sub_dir).1).await;

  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      dirs_added: &[&sub_dir],
      dirs_removed: &[&out_dir],
      ..Default::default()
    },
  )
  .await;
  assert!(time_info_state(&watcher, &item).0.is_none());

  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      dirs_removed: &[&sub_dir],
      missing_removed: &[&item, &pre_dir],
      ..Default::default()
    },
  )
  .await;
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));

  #[cfg(unix)]
  {
    let a1_slash = with_trailing_slash(&a1);
    let stage = root.join("stage");
    let icons = a1.join("icons");
    let icons_slash = with_trailing_slash(&icons);
    write_file_with_mtime(&stage, old);

    apply_watch(
      &watcher,
      &recorder,
      WatchUpdate {
        dirs_added: &[&a1, &a1_slash, &icons_slash],
        ..Default::default()
      },
    )
    .await;
    fs::rename(&stage, &icons).expect("rename stage to icons");
    wait_until(|| time_info_state(&watcher, &icons).0.is_some()).await;

    apply_watch(
      &watcher,
      &recorder,
      WatchUpdate {
        files_added: &[&icons],
        dirs_removed: &[&a1, &icons_slash],
        ..Default::default()
      },
    )
    .await;
    apply_watch(
      &watcher,
      &recorder,
      WatchUpdate {
        files_removed: &[&icons],
        dirs_removed: &[&a1_slash],
        ..Default::default()
      },
    )
    .await;
    assert_eq!(watcher_counts(&watcher).0, 0);

    let [outer, target, link] = ["outer", "target", "outer/link"].map(|rel| root.join(rel));
    fs::create_dir(&outer).expect("create outer");
    fs::create_dir(&target).expect("create target");
    let trailing_backslash = target.join("theme\\");
    write_file_with_mtime(&target.join("tf.js"), old);
    write_file_with_mtime(&trailing_backslash, old);
    std::os::unix::fs::symlink(&target, &link).expect("symlink");

    let link_slash = with_trailing_slash(&link);
    apply_watch(
      &watcher,
      &recorder,
      WatchUpdate {
        dirs_added: &[&outer, &link_slash, &target],
        ..Default::default()
      },
    )
    .await;
    assert!(time_info_state(&watcher, &trailing_backslash).0.is_some());
    assert!(time_info_state(&watcher, &target.join("theme")).0.is_none());

    apply_watch(
      &watcher,
      &recorder,
      WatchUpdate {
        dirs_removed: &[&outer, &target],
        ..Default::default()
      },
    )
    .await;
    assert!(time_info_state(&watcher, &link).0.is_some());
    assert_eq!(watcher_counts(&watcher).0, 2);

    apply_watch(
      &watcher,
      &recorder,
      WatchUpdate {
        dirs_removed: &[&link_slash],
        ..Default::default()
      },
    )
    .await;
    assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
  }

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn missing_directory_discovered_by_context_scan_survives_parent_unwatch() {
  let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let watched = root.join("watched");
  let sub = watched.join("sub");
  let gen_dir = sub.join("gen");
  let stage = root.join("stage");
  fs::create_dir_all(&watched).expect("create watched");
  fs::create_dir_all(stage.join("gen")).expect("create stage/gen");
  fs::File::create(stage.join("gen/keep"))
    .expect("create keep")
    .set_modified(old)
    .expect("set mtime");

  let watcher = FsWatcher::new(Default::default(), Default::default());
  let recorder = EventRecorder::default();
  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      dirs_added: &[&watched],
      missing_added: &[&gen_dir],
      ..Default::default()
    },
  )
  .await;

  fs::rename(&stage, &sub).expect("rename stage into watched/sub");
  watcher.trigger_event(&intern(&sub), FsEventKind::Create);
  wait_until(|| time_info_state(&watcher, &sub.join("gen/keep")).0.is_some()).await;
  assert!(time_info_state(&watcher, &gen_dir).1);

  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      dirs_removed: &[&watched],
      ..Default::default()
    },
  )
  .await;
  assert!(time_info_state(&watcher, &gen_dir).1);

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn removing_ancestor_after_parent_unwatch_clears_missing_directory_baseline() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let out = root.join("out");
  let gen_dir = out.join("gen");
  fs::create_dir_all(&gen_dir).expect("create out/gen");

  let watcher = FsWatcher::new(Default::default(), Default::default());
  let recorder = EventRecorder::default();
  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      dirs_added: &[&out],
      missing_added: &[&gen_dir],
      ..Default::default()
    },
  )
  .await;
  wait_until(|| time_info_state(&watcher, &gen_dir).1).await;

  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      dirs_removed: &[&out],
      ..Default::default()
    },
  )
  .await;
  assert!(time_info_state(&watcher, &gen_dir).1);

  fs::remove_dir_all(&out).expect("remove out");
  watcher.trigger_event(&intern(&out), FsEventKind::Remove);
  wait_until(|| !time_info_state(&watcher, &gen_dir).1).await;

  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      missing_removed: &[&gen_dir],
      ..Default::default()
    },
  )
  .await;
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
  assert_eq!(context_index_len(&watcher), 0);

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn deleting_parent_marks_nested_trailing_slash_context_absent_and_recovers() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let outer = root.join("outer");
  let inner = outer.join("mid").join("inner");
  let inner_slash = with_trailing_slash(&inner);
  fs::create_dir_all(&inner).expect("create outer/mid/inner");

  let watcher = FsWatcher::new(Default::default(), Default::default());
  let recorder = EventRecorder::default();
  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      dirs_added: &[&root, &outer, &inner_slash],
      ..Default::default()
    },
  )
  .await;
  assert!(time_info_state(&watcher, &inner_slash).1);

  fs::remove_dir_all(&outer).expect("remove outer");
  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      dirs_removed: &[&outer],
      ..Default::default()
    },
  )
  .await;
  assert!(!time_info_state(&watcher, &inner_slash).1);

  let (_, dir_timestamps) = watcher.collect_time_info_entries();
  assert!(
    dir_timestamps
      .iter()
      .any(|(name, entry)| Path::new(name) == inner_slash && *entry == TimeInfoEntry::Null),
    "nested trailing-slash context under deleted parent must read Null"
  );

  fs::create_dir_all(&inner).expect("recreate outer/mid/inner");
  watcher.trigger_event(&intern(&root), FsEventKind::Change);
  wait_until(|| time_info_state(&watcher, &inner_slash).1).await;

  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      dirs_removed: &[&root, &inner_slash],
      ..Default::default()
    },
  )
  .await;
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
  assert_eq!(context_index_len(&watcher), 0);

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn withdrawing_absent_contexts_with_retained_siblings_keeps_retained_active_and_cleans_index()
{
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let optional: Vec<_> = (0..128)
    .map(|index| root.join(format!("optional-{index}")))
    .collect();
  let optional_missing: Vec<_> = optional
    .iter()
    .take(64)
    .map(|dir| dir.join("index.js"))
    .collect();
  let retained: Vec<_> = (0..128)
    .map(|index| root.join(format!("package-{index}")))
    .collect();
  for dir in &retained {
    fs::create_dir(dir).expect("create retained dir");
  }
  let marker = root.join("marker.txt");
  fs::write(&marker, "ready").expect("write marker");

  let optional_refs: Vec<&Path> = optional.iter().map(PathBuf::as_path).collect();
  let optional_missing_refs: Vec<&Path> = optional_missing.iter().map(PathBuf::as_path).collect();
  let retained_refs: Vec<&Path> = retained.iter().map(PathBuf::as_path).collect();
  let mut initial_dirs = Vec::with_capacity(optional_refs.len() + retained_refs.len());
  initial_dirs.extend_from_slice(&optional_refs);
  initial_dirs.extend_from_slice(&retained_refs);

  let watcher = FsWatcher::new(Default::default(), Default::default());
  let recorder = EventRecorder::default();
  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      dirs_added: &initial_dirs,
      missing_added: &optional_missing_refs,
      ..Default::default()
    },
  )
  .await;

  recorder.clear();
  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      files_added: &[&marker],
      dirs_removed: &optional_refs,
      missing_removed: &optional_missing_refs,
      ..Default::default()
    },
  )
  .await;

  let probe = retained[0].join("still-watched.txt");
  fs::write(&probe, "edited").expect("write probe");
  watcher.trigger_event(&intern(&probe), FsEventKind::Create);
  wait_until(|| recorder.has_changed(&retained[0])).await;

  apply_watch(
    &watcher,
    &recorder,
    WatchUpdate {
      files_removed: &[&marker],
      dirs_removed: &retained_refs,
      ..Default::default()
    },
  )
  .await;
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
  assert_eq!(context_index_len(&watcher), 0);

  watcher.close().await.expect("close watcher");
}
