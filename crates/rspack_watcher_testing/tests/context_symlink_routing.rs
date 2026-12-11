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

  fn snapshot(&self) -> Vec<String> {
    self.0.lock().expect("lock recorder").clone()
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

fn dir_safe_time(watcher: &FsWatcher, dir: &Path) -> Option<u64> {
  let (_, dir_timestamps) = watcher.collect_time_info_entries();
  dir_timestamps.into_iter().find_map(|(name, entry)| {
    if Path::new(&name) == dir
      && let TimeInfoEntry::OnlySafeTimeEntry { safe_time } = entry
    {
      Some(safe_time)
    } else {
      None
    }
  })
}

fn has_file_entry(watcher: &FsWatcher, file: &Path) -> bool {
  let (file_timestamps, _) = watcher.collect_time_info_entries();
  file_timestamps
    .into_iter()
    .any(|(name, entry)| Path::new(&name) == file && matches!(entry, TimeInfoEntry::Entry { .. }))
}

#[tokio::test]
async fn context_external_file_symlink_notifies_on_target_edit_and_cleans_up_on_unwatch() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let ctx = root.join("ctx");
  let outside = root.join("outside");
  let real_file = outside.join("real.js");
  let link_file = ctx.join("link.js");
  fs::create_dir_all(&ctx).expect("create ctx");
  fs::create_dir_all(&outside).expect("create outside");
  write_aged(&real_file, "export const v = 1;\n");
  symlink(&real_file, &link_file).expect("symlink file");
  tokio::time::sleep(Duration::from_millis(300)).await;

  let watcher = new_follow_watcher();
  let recorder = EventRecorder::default();
  watch_dirs(&watcher, &recorder, &[&ctx], &[]).await;
  tokio::time::sleep(Duration::from_millis(300)).await;
  recorder.clear();

  let before_safe = dir_safe_time(&watcher, &ctx).unwrap_or(0);
  fs::write(&real_file, "export const v = 2;\n").expect("edit external target");
  wait_until(
    || recorder.has_changed(&ctx),
    "ctx change after external file symlink target edit",
  )
  .await;

  let after_safe = dir_safe_time(&watcher, &ctx).unwrap_or(0);
  assert!(
    after_safe >= before_safe && after_safe > 0,
    "ctx safe_time should advance after external file edit (before={before_safe}, after={after_safe})"
  );

  watch_dirs(&watcher, &recorder, &[], &[&ctx]).await;
  assert_eq!(
    watcher.index_sizes(),
    (0, 0),
    "unwatching ctx must prune both ctx and external target directory"
  );
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn context_external_file_symlink_retarget_and_shared_target_unwatch() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let ctx_a = root.join("ctx-a");
  let ctx_b = root.join("ctx-b");
  let ext_1 = root.join("ext-1");
  let ext_2 = root.join("ext-2");
  let shared = ext_1.join("shared.js");
  let other = ext_2.join("other.js");
  let link_a = ctx_a.join("dep.js");
  let link_b = ctx_b.join("dep.js");
  let staged = root.join("staged-link");

  for d in [&ctx_a, &ctx_b, &ext_1, &ext_2] {
    fs::create_dir_all(d).expect("create dir");
  }
  write_aged(&shared, "export const s = 1;\n");
  write_aged(&other, "export const o = 1;\n");
  symlink(&shared, &link_a).expect("symlink a");
  symlink(&shared, &link_b).expect("symlink b");
  tokio::time::sleep(Duration::from_millis(300)).await;

  let watcher = new_follow_watcher();
  let recorder = EventRecorder::default();
  watch_dirs(&watcher, &recorder, &[&ctx_a, &ctx_b], &[]).await;
  tokio::time::sleep(Duration::from_millis(300)).await;
  recorder.clear();

  // Editing the shared target notifies both ctx_a and ctx_b.
  fs::write(&shared, "export const s = 2;\n").expect("edit shared");
  wait_until(
    || recorder.has_changed(&ctx_a) && recorder.has_changed(&ctx_b),
    "both contexts notified for shared file symlink target",
  )
  .await;

  // Retarget ctx_a/dep.js -> ext_2/other.js.
  recorder.clear();
  symlink(&other, &staged).expect("create staged symlink");
  fs::rename(&staged, &link_a).expect("retarget link_a");
  wait_until(
    || recorder.has_changed(&ctx_a),
    "ctx_a notified on symlink retarget",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  recorder.clear();

  // Editing ext_2/other.js notifies ctx_a (not ctx_b).
  fs::write(&other, "export const o = 2;\n").expect("edit other");
  wait_until(
    || recorder.has_changed(&ctx_a),
    "ctx_a notified after retargeted target edit",
  )
  .await;
  assert!(
    !recorder.has_changed(&ctx_b),
    "ctx_b should not be notified for ext_2/other.js: {:?}",
    recorder.snapshot()
  );

  // Editing ext_1/shared.js still notifies ctx_b (and no longer ctx_a).
  recorder.clear();
  fs::write(&shared, "export const s = 3;\n").expect("edit shared again");
  wait_until(
    || recorder.has_changed(&ctx_b),
    "ctx_b still notified after ctx_a retargeted away",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(150)).await;
  assert!(
    !recorder.has_changed(&ctx_a),
    "ctx_a should no longer be notified for old target ext_1/shared.js: {:?}",
    recorder.snapshot()
  );

  watch_dirs(&watcher, &recorder, &[], &[&ctx_a, &ctx_b]).await;
  assert_eq!(watcher.index_sizes(), (0, 0));
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn context_external_directory_symlink_notifies_on_deep_target_edit_and_retarget() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let ctx = root.join("ctx");
  let outside_a = root.join("outside-a");
  let outside_a_sub = outside_a.join("sub");
  let deep_a = outside_a_sub.join("deep.js");
  let outside_b = root.join("outside-b");
  let fresh_b = outside_b.join("fresh.js");
  let linked = ctx.join("linked");
  let staged = root.join("staged-dir-link");

  for d in [&ctx, &outside_a_sub, &outside_b] {
    fs::create_dir_all(d).expect("create dir");
  }
  write_aged(&deep_a, "export const a = 1;\n");
  write_aged(&fresh_b, "export const b = 1;\n");
  symlink(&outside_a, &linked).expect("symlink dir");
  tokio::time::sleep(Duration::from_millis(300)).await;

  let watcher = new_follow_watcher();
  let recorder = EventRecorder::default();
  watch_dirs(&watcher, &recorder, &[&ctx], &[]).await;

  assert!(
    has_file_entry(&watcher, &linked.join("sub/deep.js")),
    "initial scan must report ctx/linked/sub/deep.js"
  );
  assert!(
    dir_safe_time(&watcher, &linked).is_some(),
    "initial scan must report ctx/linked in directory timestamps"
  );

  tokio::time::sleep(Duration::from_millis(300)).await;
  recorder.clear();

  // Real disk write inside external target outside ctx's common root.
  fs::write(&deep_a, "export const a = 2;\n").expect("edit deep_a");
  wait_until(
    || recorder.has_changed(&ctx),
    "ctx notified on deep file edit inside external directory symlink",
  )
  .await;

  // Retarget ctx/linked -> outside-b.
  recorder.clear();
  symlink(&outside_b, &staged).expect("create staged dir symlink");
  fs::rename(&staged, &linked).expect("retarget dir symlink");
  wait_until(
    || recorder.has_changed(&ctx) && has_file_entry(&watcher, &linked.join("fresh.js")),
    "ctx rescanned after directory symlink retarget",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  recorder.clear();

  // Real disk write inside new target outside-b notifies ctx.
  fs::write(&fresh_b, "export const b = 2;\n").expect("edit fresh_b");
  wait_until(
    || recorder.has_changed(&ctx),
    "ctx notified on edit inside retargeted directory symlink",
  )
  .await;

  watch_dirs(&watcher, &recorder, &[], &[&ctx]).await;
  assert_eq!(watcher.index_sizes(), (0, 0));
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn two_contexts_sharing_external_directory_symlink_preserve_target_on_partial_unwatch() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let ctx_a = root.join("ctx-a");
  let ctx_b = root.join("ctx-b");
  let outside = root.join("outside");
  let file = outside.join("index.js");

  for d in [&ctx_a, &ctx_b, &outside] {
    fs::create_dir_all(d).expect("create dir");
  }
  write_aged(&file, "export const v = 1;\n");
  symlink(&outside, ctx_a.join("dep")).expect("symlink a");
  symlink(&outside, ctx_b.join("dep")).expect("symlink b");
  tokio::time::sleep(Duration::from_millis(300)).await;

  let watcher = new_follow_watcher();
  let recorder = EventRecorder::default();
  watch_dirs(&watcher, &recorder, &[&ctx_a, &ctx_b], &[]).await;
  tokio::time::sleep(Duration::from_millis(300)).await;
  recorder.clear();

  fs::write(&file, "export const v = 2;\n").expect("edit shared dir file");
  wait_until(
    || recorder.has_changed(&ctx_a) && recorder.has_changed(&ctx_b),
    "both contexts notified for shared directory symlink",
  )
  .await;

  // Unwatch ctx_a; ctx_b must continue receiving edits from outside/index.js.
  watch_dirs(&watcher, &recorder, &[], &[&ctx_a]).await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  recorder.clear();

  fs::write(&file, "export const v = 3;\n").expect("edit shared dir file again");
  wait_until(
    || recorder.has_changed(&ctx_b),
    "surviving ctx_b still notified after ctx_a unwatch",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(150)).await;
  assert!(
    !recorder.has_changed(&ctx_a),
    "unwatched ctx_a must not be notified: {:?}",
    recorder.snapshot()
  );

  watch_dirs(&watcher, &recorder, &[], &[&ctx_b]).await;
  assert_eq!(watcher.index_sizes(), (0, 0));
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn context_file_symlink_same_dir_two_aliases_keeps_target_when_one_deleted() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let ctx = root.join("ctx");
  let outside = root.join("outside");
  let real_file = outside.join("real.js");
  let alias_a = ctx.join("a.js");
  let alias_b = ctx.join("b.js");

  fs::create_dir_all(&ctx).expect("create ctx");
  fs::create_dir_all(&outside).expect("create outside");
  write_aged(&real_file, "export const v = 1;\n");
  symlink(&real_file, &alias_a).expect("symlink a");
  symlink(&real_file, &alias_b).expect("symlink b");
  tokio::time::sleep(Duration::from_millis(300)).await;

  let watcher = new_follow_watcher();
  let recorder = EventRecorder::default();
  watch_dirs(&watcher, &recorder, &[&ctx], &[]).await;
  tokio::time::sleep(Duration::from_millis(300)).await;
  recorder.clear();

  // Delete one alias; the second alias in the same directory keeps outside/real.js wired.
  fs::remove_file(&alias_a).expect("remove alias_a");
  wait_until(
    || recorder.has_changed(&ctx),
    "ctx notified on alias_a removal",
  )
  .await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  recorder.clear();

  fs::write(&real_file, "export const v = 2;\n").expect("edit real_file");
  wait_until(
    || recorder.has_changed(&ctx),
    "ctx still notified via remaining alias_b",
  )
  .await;

  watch_dirs(&watcher, &recorder, &[], &[&ctx]).await;
  assert_eq!(watcher.index_sizes(), (0, 0));
  watcher.close().await.expect("close watcher");
}
