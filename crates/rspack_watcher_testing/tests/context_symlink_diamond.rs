#![cfg(unix)]

use std::{
  fs,
  os::unix::fs::symlink,
  sync::{Arc, Mutex},
  time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherOptions, TimeInfoEntry,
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

fn intern(path: impl AsRef<Path>) -> InternedPath {
  InternedPath::from(path.as_ref())
}

fn write_aged(path: &Path, contents: &str) {
  let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  fs::write(path, contents).expect("write aged file");
  fs::File::options()
    .write(true)
    .open(path)
    .expect("open aged file")
    .set_modified(old)
    .expect("set aged mtime");
}

fn new_follow_watcher() -> FsWatcher {
  FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      aggregate_timeout: Some(50),
      ..Default::default()
    },
    Default::default(),
  )
}

async fn watch_dirs(
  watcher: &FsWatcher,
  recorder: &EventRecorder,
  added: &[&Path],
  removed: &[&Path],
) {
  let to_iter = |paths: &[&Path]| paths.iter().map(intern).collect::<Vec<_>>().into_iter();
  watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (to_iter(added), to_iter(removed)),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;
}

async fn wait_until(mut cond: impl FnMut() -> bool, msg: &str) {
  let deadline = Instant::now() + Duration::from_secs(5);
  while !cond() {
    assert!(Instant::now() < deadline, "timed out waiting for: {msg}");
    tokio::time::sleep(Duration::from_millis(20)).await;
  }
}

fn has_file_entry(watcher: &FsWatcher, file: &Path) -> bool {
  let (file_timestamps, _) = watcher.collect_time_info_entries();
  file_timestamps
    .into_iter()
    .any(|(name, entry)| Path::new(&name) == file && matches!(entry, TimeInfoEntry::Entry { .. }))
}

fn tracked_dir_count(watcher: &FsWatcher) -> usize {
  watcher.collect_time_info_entries().1.len()
}

#[tokio::test]
async fn diamond_directory_symlinks_avoid_combinatorial_slot_explosion() {
  const LAYERS: usize = 10;

  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();

  let mut dirs = Vec::with_capacity(LAYERS + 1);
  for i in 0..=LAYERS {
    let dir = root.join(format!("layer-{i}"));
    fs::create_dir_all(&dir).expect("create layer dir");
    dirs.push(dir);
  }
  let leaf_file = dirs[LAYERS].join("deep.js");
  write_aged(&leaf_file, "export const v = 1;\n");

  for i in 0..LAYERS {
    symlink(&dirs[i + 1], dirs[i].join(format!("a-{i}"))).expect("symlink a");
    symlink(&dirs[i + 1], dirs[i].join(format!("b-{i}"))).expect("symlink b");
  }
  tokio::time::sleep(Duration::from_millis(300)).await;

  let ctx = &dirs[0];
  let watcher = new_follow_watcher();
  let recorder = EventRecorder::default();
  watch_dirs(&watcher, &recorder, &[ctx], &[]).await;

  // Without physical deduplication, 10 binary diamond layers would create 2^11 - 1 = 2047 DirSlots.
  assert_eq!(
    tracked_dir_count(&watcher),
    LAYERS + 1,
    "10-layer diamond must allocate exactly O(k) = {} physical DirSlots",
    LAYERS + 1
  );
  assert_eq!(
    watcher.index_sizes().0,
    LAYERS * 2 + 1,
    "10-layer diamond must record only 2k symlink entries + 1 leaf file"
  );
  assert!(
    has_file_entry(&watcher, &leaf_file),
    "leaf file inside physical diamond target must be scanned"
  );

  tokio::time::sleep(Duration::from_millis(300)).await;
  recorder.clear();

  // Editing leaf file propagates through the DAG and notifies ctx.
  fs::write(&leaf_file, "export const v = 2;\n").expect("edit leaf file");
  wait_until(
    || recorder.has_changed(ctx),
    "ctx notified on leaf edit through 10-layer diamond",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  // Deleting one of the two top aliases (`a-0`) keeps layer-1..layer-10 watched via `b-0`.
  recorder.clear();
  fs::remove_file(ctx.join("a-0")).expect("remove top alias a-0");
  wait_until(
    || recorder.has_changed(ctx),
    "ctx notified on top alias a-0 removal",
  )
  .await;
  assert_eq!(
    tracked_dir_count(&watcher),
    LAYERS + 1,
    "remaining alias b-0 must keep all physical layer slots alive"
  );
  tokio::time::sleep(Duration::from_millis(200)).await;

  recorder.clear();
  fs::write(&leaf_file, "export const v = 3;\n").expect("edit leaf after removing a-0");
  wait_until(
    || recorder.has_changed(ctx),
    "ctx still notified via surviving alias b-0",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  // Deleting the second top alias (`b-0`) cascades and prunes all 10 physical target layers.
  recorder.clear();
  fs::remove_file(ctx.join("b-0")).expect("remove top alias b-0");
  wait_until(
    || recorder.has_changed(ctx) && tracked_dir_count(&watcher) == 1,
    "removing last alias b-0 must prune all downstream physical layer slots",
  )
  .await;

  watch_dirs(&watcher, &recorder, &[], &[ctx]).await;
  assert_eq!(watcher.index_sizes(), (0, 0));
  assert_eq!(tracked_dir_count(&watcher), 0);
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn live_dir_symlink_to_warm_file_only_directory_attaches_nested_subdirs() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();

  let ctx = root.join("ctx");
  let warm = root.join("warm");
  let warm_sub = warm.join("sub");
  let warm_file = warm.join("top.js");
  let warm_deep = warm_sub.join("deep.js");

  fs::create_dir_all(&ctx).expect("create ctx");
  fs::create_dir_all(&warm_sub).expect("create warm/sub");
  write_aged(&warm_file, "export const top = 1;\n");
  write_aged(&warm_deep, "export const deep = 1;\n");
  tokio::time::sleep(Duration::from_millis(300)).await;

  let watcher = new_follow_watcher();
  let recorder = EventRecorder::default();

  // Watch `ctx` as a context AND `warm/top.js` as a file so `warm` is already
  // scanned (warm, non-nested) with `warm/sub` known in `warm.directories` but
  // not yet nested-watched or scanned.
  watcher
    .watch(
      (std::iter::once(intern(&warm_file)), std::iter::empty()),
      (std::iter::once(intern(&ctx)), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;
  tokio::time::sleep(Duration::from_millis(300)).await;

  // Live-create `ctx/linked -> warm` pointing to the already-warm directory.
  recorder.clear();
  symlink(&warm, ctx.join("linked")).expect("create live symlink to warm dir");
  wait_until(
    || recorder.has_changed(&ctx),
    "ctx notified on live symlink creation to warm directory",
  )
  .await;
  wait_until(
    || has_file_entry(&watcher, &warm_deep),
    "nested subdir inside warm target must be attached and scanned",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  // Editing `warm/sub/deep.js` must now propagate through `warm` -> `ctx`.
  recorder.clear();
  fs::write(&warm_deep, "export const deep = 2;\n").expect("edit deep file in warm subdir");
  wait_until(
    || recorder.has_changed(&ctx),
    "ctx notified on edit inside nested subdir of warm symlink target",
  )
  .await;

  watcher
    .watch(
      (std::iter::empty(), std::iter::once(intern(&warm_file))),
      (std::iter::empty(), std::iter::once(intern(&ctx))),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;
  assert_eq!(watcher.index_sizes(), (0, 0));
  assert_eq!(tracked_dir_count(&watcher), 0);
  watcher.close().await.expect("close watcher");
}
