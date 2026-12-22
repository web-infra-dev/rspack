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

#[tokio::test]
async fn deleting_an_external_file_keeps_its_link_and_recreation_notifies_the_context() {
  check_target_recreation(false).await;
}

#[tokio::test]
async fn replacing_a_watched_file_with_a_directory_notifies_the_context() {
  check_target_recreation(true).await;
}

async fn check_target_recreation(as_directory: bool) {
  use notify::{
    Event, EventKind,
    event::{CreateKind, RemoveKind},
  };
  use rspack_watcher::{FsEventKind, testing::DirectoryAnalyzer};

  let tmp = tempfile::tempdir().expect("create fixture");
  let root = tmp
    .path()
    .canonicalize()
    .expect("resolve fixture")
    .assert_utf8();
  let ctx = root.join("ctx");
  let target = root.join("file");
  let link = ctx.join("link");
  fs::create_dir(&ctx).expect("create context");
  fs::write(&target, "first").expect("write external file");
  symlink("../file", &link).expect("create relative link");

  let mut analyzer = DirectoryAnalyzer::with_follow_symlinks(true);
  analyzer
    .register_and_scan_context(intern(&ctx), SystemTime::now())
    .await
    .expect("scan context");

  fs::remove_file(&target).expect("delete external file");
  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::File)).add_path(target.clone().into_std_path_buf()),
  );
  let removed = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
    .await
    .expect("external target disappears");
  assert_eq!(removed.raw, [(intern(&link), FsEventKind::Change)]);
  assert_eq!(removed.dependencies, [(intern(&ctx), FsEventKind::Change)]);
  assert_eq!(
    analyzer.context_link_aliases(&intern(&target)),
    [intern(&link)]
  );

  // Keep the recreated target's mtime distinct from the symlink's own mtime.
  let kind = if as_directory {
    fs::create_dir(&target).expect("replace target with a directory");
    fs::File::open(&target)
      .expect("open directory")
      .set_modified(UNIX_EPOCH + Duration::from_secs(1_600_000_000))
      .expect("age directory");
    CreateKind::Folder
  } else {
    write_aged(&target, "second");
    CreateKind::File
  };
  analyzer
    .on_native_event(Event::new(EventKind::Create(kind)).add_path(target.into_std_path_buf()));
  let recreated = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
    .await
    .expect("external target reappears");
  assert_eq!(recreated.raw, [(intern(&link), FsEventKind::Change)]);
  assert_eq!(
    recreated.dependencies,
    [(intern(&ctx), FsEventKind::Change)]
  );
}

#[tokio::test]
async fn initially_dangling_context_links_do_not_subscribe_to_a_guessed_target() {
  use notify::{
    Event, EventKind,
    event::{CreateKind, DataChange, ModifyKind},
  };
  use rspack_watcher::{FsEventKind, testing::DirectoryAnalyzer};

  let tmp = tempfile::tempdir().expect("create fixture");
  let root = tmp
    .path()
    .canonicalize()
    .expect("resolve fixture")
    .assert_utf8();
  let ctx = root.join("ctx");
  let target = root.join("file");
  let absent = root.join("absent");
  let marker = ctx.join("marker");
  fs::create_dir(&ctx).expect("create context");
  fs::write(&target, "first").expect("write unrelated file");
  symlink("../missing/../file", ctx.join("link")).expect("create link through missing directory");
  symlink("../absent", ctx.join("other")).expect("create dangling link");

  let mut analyzer = DirectoryAnalyzer::with_follow_symlinks(true);
  analyzer
    .register_and_scan_context(intern(&ctx), SystemTime::now())
    .await
    .expect("scan context");
  assert!(analyzer.context_link_aliases(&intern(&target)).is_empty());
  assert!(analyzer.context_link_aliases(&intern(&absent)).is_empty());

  write_aged(&target, "second");
  analyzer.on_native_event(
    Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)))
      .add_path(target.into_std_path_buf()),
  );
  // The next notification must be for the marker, even after editing the unrelated file.
  fs::write(&marker, "change").expect("write marker");
  analyzer.on_native_event(
    Event::new(EventKind::Create(CreateKind::File)).add_path(marker.clone().into_std_path_buf()),
  );
  let batch = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
    .await
    .expect("marker event");
  assert_eq!(batch.raw, [(intern(&marker), FsEventKind::Create)]);
}

#[tokio::test]
async fn retargeting_to_a_missing_file_drops_the_old_context_subscription() {
  use notify::{
    Event, EventKind,
    event::{ModifyKind, RenameMode},
  };
  use rspack_watcher::{FsEventKind, testing::DirectoryAnalyzer};

  let tmp = tempfile::tempdir().expect("create fixture");
  let root = tmp
    .path()
    .canonicalize()
    .expect("resolve fixture")
    .assert_utf8();
  let ctx = root.join("ctx");
  let target = root.join("file");
  let link = ctx.join("link");
  let staged = root.join("staged");
  fs::create_dir(&ctx).expect("create context");
  fs::write(&target, "first").expect("write external file");
  symlink("../file", &link).expect("create relative link");
  let mut analyzer = DirectoryAnalyzer::with_follow_symlinks(true);
  analyzer
    .register_and_scan_context(intern(&ctx), SystemTime::now())
    .await
    .expect("scan context");
  assert_eq!(
    analyzer.context_link_aliases(&intern(&target)),
    [intern(&link)]
  );

  symlink("../absent", &staged).expect("stage dangling link");
  fs::rename(staged, &link).expect("retarget link");
  analyzer.on_native_event(
    Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::To)))
      .add_path(link.into_std_path_buf()),
  );
  let batch = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
    .await
    .expect("retarget event");
  assert_eq!(batch.dependencies, [(intern(&ctx), FsEventKind::Change)]);
  assert!(analyzer.context_link_aliases(&intern(&target)).is_empty());
  assert!(
    analyzer
      .context_link_aliases(&intern(root.join("absent")))
      .is_empty()
  );
}

#[tokio::test]
async fn retargeting_file_symlink_preserves_timestamp_and_reports_subsequent_delete() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let ctx = root.join("ctx");
  let target_a = root.join("a.js");
  let target_b = root.join("b.js");
  let link = ctx.join("link.js");
  let staged = root.join("staged.js");
  fs::create_dir(&ctx).expect("create ctx");
  fs::write(&target_a, "a").expect("write a");
  fs::write(&target_b, "b").expect("write b");
  symlink(&target_a, &link).expect("create link -> a");

  let watcher = new_follow_watcher();
  let recorder = EventRecorder::default();
  watch_dirs(&watcher, &recorder, &[ctx.as_path()], &[]).await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  recorder.clear();

  symlink(&target_b, &staged).expect("stage link -> b");
  fs::rename(&staged, &link).expect("atomically retarget link");
  wait_until(|| recorder.has_changed(&ctx), "retarget notifies ctx").await;

  let (files, _) = watcher.collect_time_info_entries();
  assert!(
    files.iter().any(|(path, _)| path == link.as_str()),
    "link timestamp must be preserved after retarget: {files:?}"
  );

  recorder.clear();
  fs::remove_file(&link).expect("remove retargeted link");
  wait_until(
    || recorder.has_changed(&ctx),
    "deleting retargeted link notifies ctx",
  )
  .await;
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn context_file_symlink_does_not_leak_external_directory_time_info() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let ctx = root.join("ctx");
  let external = root.join("external");
  fs::create_dir(&ctx).expect("create ctx");
  fs::create_dir(&external).expect("create external");
  let target_a = external.join("a.js");
  let unrelated_b = external.join("b.js");
  fs::write(&target_a, "a1").expect("write a");
  fs::write(&unrelated_b, "b1").expect("write b");
  let link = ctx.join("link.js");
  symlink(&target_a, &link).expect("create link -> external/a.js");
  #[cfg(target_os = "macos")]
  tokio::time::sleep(Duration::from_millis(500)).await;

  let watcher = new_follow_watcher();
  let recorder = EventRecorder::default();
  watch_dirs(&watcher, &recorder, &[ctx.as_path()], &[]).await;
  tokio::time::sleep(Duration::from_millis(200)).await;

  let (files, dirs) = watcher.collect_time_info_entries();
  assert!(
    files.iter().any(|(path, _)| path == link.as_str()),
    "context link timestamp must be present: {files:?}"
  );
  assert!(
    !files
      .iter()
      .any(|(path, _)| Path::new(path).starts_with(external.as_path())),
    "internal SymlinkFileTarget must not leak external files into time_info: {files:?}"
  );
  assert!(
    !dirs
      .iter()
      .any(|(path, _)| Path::new(path).starts_with(external.as_path())),
    "internal SymlinkFileTarget must not leak external dir into time_info: {dirs:?}"
  );

  // Editing an unrelated file in external/ stays silent; editing target_a notifies ctx.
  recorder.clear();
  fs::write(&unrelated_b, "b2").expect("edit unrelated b");
  tokio::time::sleep(Duration::from_millis(200)).await;
  assert!(
    !recorder.has_changed(&ctx),
    "editing unrelated external/b.js must stay silent: {:?}",
    recorder.snapshot()
  );

  fs::write(&target_a, "a2").expect("edit target a");
  wait_until(
    || recorder.has_changed(&ctx),
    "editing target external/a.js notifies ctx",
  )
  .await;

  // Adding an independent explicit subscription in external/ exports external/ timestamps normally.
  watcher
    .watch(
      (std::iter::once(intern(&unrelated_b)), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(recorder.clone()),
      Box::new(recorder.clone()),
    )
    .await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  let (files, _) = watcher.collect_time_info_entries();
  assert!(
    files.iter().any(|(path, _)| path == unrelated_b.as_str()),
    "explicit file subscription in external/ must export time_info: {files:?}"
  );

  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn deleting_symlink_target_respects_subscription_order() {
  use tokio::sync::mpsc;

  #[derive(Clone, Copy)]
  enum Order {
    DirThenFile,
    DirThenMissing,
    FileThenDir,
    Simultaneous,
  }

  type Batch = (FxHashSet<String>, FxHashSet<String>);
  struct BatchRecorder(mpsc::UnboundedSender<Batch>);
  impl EventAggregateHandler for BatchRecorder {
    fn on_event_handle(&self, changed: FxHashSet<String>, deleted: FxHashSet<String>) {
      let _ = self.0.send((changed, deleted));
    }
  }
  impl EventHandler for BatchRecorder {}

  for order in [
    Order::DirThenFile,
    Order::DirThenMissing,
    Order::FileThenDir,
    Order::Simultaneous,
  ] {
    let tmp = tempfile::tempdir().expect("create tempdir");
    let root = tmp
      .path()
      .canonicalize()
      .expect("canonicalize tempdir")
      .assert_utf8();
    let src = root.join("src");
    let pkg = root.join("pkg");
    fs::create_dir(&src).expect("create src");
    fs::create_dir(&pkg).expect("create pkg");
    let target = pkg.join("a.js");
    fs::write(&target, "a").expect("write target");
    let link = src.join("link.js");
    symlink(&target, &link).expect("create link");
    #[cfg(target_os = "macos")]
    tokio::time::sleep(Duration::from_millis(500)).await;

    let watcher = new_follow_watcher();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let watch_step =
      |files: Vec<InternedPath>, dirs: Vec<InternedPath>, missing: Vec<InternedPath>| {
        watcher.watch(
          (files.into_iter(), std::iter::empty()),
          (dirs.into_iter(), std::iter::empty()),
          (missing.into_iter(), std::iter::empty()),
          SystemTime::now(),
          Box::new(BatchRecorder(tx.clone())),
          Box::new(BatchRecorder(tx.clone())),
        )
      };

    match order {
      Order::DirThenFile => {
        watch_step(vec![], vec![intern(&src)], vec![]).await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        watch_step(vec![intern(&link)], vec![], vec![]).await;
      }
      Order::DirThenMissing => {
        watch_step(vec![], vec![intern(&src)], vec![]).await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        watch_step(vec![], vec![], vec![intern(&link)]).await;
      }
      Order::FileThenDir => {
        watch_step(vec![intern(&link)], vec![], vec![]).await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        watch_step(vec![], vec![intern(&src)], vec![]).await;
      }
      Order::Simultaneous => {
        watch_step(vec![intern(&link)], vec![intern(&src)], vec![]).await;
      }
    }

    tokio::time::sleep(Duration::from_millis(200)).await;
    while rx.try_recv().is_ok() {}

    fs::remove_file(&target).expect("remove target");
    let (changed, deleted) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
      .await
      .expect("wait for target removal batch")
      .expect("batch present");
    watcher.close().await.expect("close watcher");

    assert!(
      changed.contains(src.as_str()),
      "src dir must be changed: changed={changed:?}, deleted={deleted:?}"
    );
    match order {
      Order::DirThenFile | Order::DirThenMissing => {
        assert!(
          deleted.contains(link.as_str()) && !changed.contains(link.as_str()),
          "dir-first order must aggregate link as deleted: changed={changed:?}, deleted={deleted:?}"
        );
      }
      Order::FileThenDir | Order::Simultaneous => {
        assert!(
          changed.contains(link.as_str()) && !deleted.contains(link.as_str()),
          "file-first/simultaneous order must aggregate link as changed: changed={changed:?}, deleted={deleted:?}"
        );
      }
    }
  }
}

#[tokio::test]
async fn initial_missing_of_symlink_target_respects_subscription_order() {
  use std::time::UNIX_EPOCH;

  use rspack_watcher::{FsEventKind, FsWatcherIgnored, testing::ScanHarness};

  #[derive(Clone, Copy, Debug)]
  enum Order {
    DirThenFile,
    FileThenDir,
  }

  for order in [Order::DirThenFile, Order::FileThenDir] {
    let tmp = tempfile::tempdir().expect("create tempdir");
    let root = tmp
      .path()
      .canonicalize()
      .expect("canonicalize tempdir")
      .assert_utf8();
    let src = root.join("src");
    let pkg = root.join("pkg");
    fs::create_dir(&src).expect("create src");
    fs::create_dir(&pkg).expect("create pkg");
    let target = pkg.join("a.js");
    fs::write(&target, "a").expect("write target");
    let link = src.join("link.js");
    symlink(&target, &link).expect("create link");

    let harness = ScanHarness::new(FsWatcherIgnored::None, true);
    let src_p = intern(&src);
    let pkg_p = intern(&pkg);
    let link_p = intern(&link);

    let update = |files, dirs| {
      harness.update(
        (files, vec![]),
        (dirs, vec![]),
        (vec![], vec![]),
        UNIX_EPOCH,
      )
    };
    match order {
      Order::DirThenFile => {
        update(vec![], vec![src_p.clone()])
          .await
          .expect("watch src");
        // Scanning src attaches SymlinkFileTarget on pkg/a.js before pkg's initial scan runs.
        harness.scan_directory(&src_p, true).await;
        update(vec![link_p.clone()], vec![])
          .await
          .expect("watch link");
      }
      Order::FileThenDir => {
        update(vec![link_p.clone()], vec![])
          .await
          .expect("watch link");
        update(vec![], vec![src_p.clone()])
          .await
          .expect("watch src");
        // Scanning src attaches SymlinkFileTarget on pkg/a.js after ExternalEntry.
        harness.scan_directory(&src_p, true).await;
      }
    }

    // Target disappears after both subscriptions are attached, before pkg finishes initial scan.
    fs::remove_file(&target).expect("remove target before pkg initial scan");
    let (events, _) = harness.scan_directory(&pkg_p, true).await;
    harness.close();

    let link_kinds: Vec<FsEventKind> = events
      .into_iter()
      .filter(|(p, _)| *p == link_p)
      .map(|(_, k)| k)
      .collect();
    match order {
      Order::DirThenFile => {
        assert_eq!(
          link_kinds,
          vec![FsEventKind::Change, FsEventKind::Remove],
          "dir-first initial-missing must emit Change then Remove: {link_kinds:?}"
        );
      }
      Order::FileThenDir => {
        assert_eq!(
          link_kinds,
          vec![FsEventKind::Remove, FsEventKind::Change],
          "file-first initial-missing must emit Remove then Change: {link_kinds:?}"
        );
      }
    }
  }
}
