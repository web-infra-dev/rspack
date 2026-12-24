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
use rspack_util::{fx_hash::FxHashSet, time::system_time_to_millis};
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
  TimeInfoEntries, TimeInfoEntry,
  testing::{DirectoryAnalyzer, ScanHarness, watcher_counts},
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

fn intern(path: impl AsRef<Path>) -> InternedPath {
  InternedPath::from(path.as_ref())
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

fn find_entry<'a>(entries: &'a TimeInfoEntries, target: &Path) -> Option<&'a TimeInfoEntry> {
  entries
    .iter()
    .find(|(path, _)| Path::new(path) == target)
    .map(|(_, entry)| entry)
}

async fn watch_update(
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

#[cfg(unix)]
#[cfg(not(windows))]
async fn wait_for_recorded_path(recorder: &Recorder, path: &Path, label: &str) {
  let target = path.as_str().to_owned();
  let deadline = Instant::now() + Duration::from_secs(5);
  while !recorder.contains(&target) {
    assert!(
      Instant::now() < deadline,
      "timed out waiting for {label}: {target}"
    );
    tokio::time::sleep(Duration::from_millis(1)).await;
  }
}

#[cfg(unix)]
#[cfg(not(windows))]
async fn drain_event_queue(watched_dir: &Path, recorder: &Recorder) {
  let marker = watched_dir.join("drain-marker");
  fs::write(&marker, "ready").expect("write event marker");
  wait_for_recorded_path(recorder, &marker, "event marker callback").await;
}

/// Regression contract for #76: moving an intermediate directory away and then
/// withdrawing a nested context subscription must clear deleted descendants
/// in both ordinary and symlinked layouts.
///
/// Unix-only because under `feature = "testing"` (`WatcherDirectoriesAnalyzer`),
/// Windows `ReadDirectoryChangesW` holds an open handle on `views`, so NTFS
/// rejects renaming its ancestor `docs` before `views` is unwatched.
#[cfg(unix)]
// Windows NTFS forbids renaming an ancestor (`docs`) while a descendant (`views`)
// holds an open `ReadDirectoryChangesW` handle.
#[cfg(not(windows))]
#[tokio::test]
async fn moving_intermediate_directory_and_unwatching_nested_context_clears_descendants() {
  rspack_watcher::testing::setup_test_fs_accuracy();
  let old_mtime = UNIX_EPOCH + Duration::from_secs(1_600_000_000);

  for linked in [false, true] {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp
      .path()
      .canonicalize()
      .expect("canonicalize")
      .assert_utf8();
    let templates = root.join("templates");
    let packages = templates.join("packages");
    let docs = packages.join("docs");
    let views = docs.join("views");
    let nested = views.join("nested");
    let theme = nested.join("theme.txt");
    let archived = root.join("archived");
    let ready_dir = root.join("scanner-ready");

    fs::create_dir(&templates).expect("create templates");
    fs::create_dir(&ready_dir).expect("create readiness directory");
    if linked {
      let physical = root.join("workspace-packages");
      fs::create_dir(&physical).expect("create physical");
      symlink_dir(&physical, &packages).expect("symlink packages");
    }
    fs::create_dir_all(&nested).expect("create nested");
    write_with_mtime(&theme, "initial", old_mtime);
    for dir in [&nested, &views, &docs, &packages, &templates] {
      set_dir_mtime(dir, old_mtime);
    }
    set_dir_mtime(&ready_dir, SystemTime::now() + Duration::from_secs(60));

    let watcher = FsWatcher::new(
      FsWatcherOptions {
        aggregate_timeout: Some(15),
        follow_symlinks: false,
        ..Default::default()
      },
      Default::default(),
    );
    let recorder = Recorder::default();
    watch_update(
      &watcher,
      &recorder,
      (&[], &[]),
      (&[templates.clone(), views.clone(), ready_dir.clone()], &[]),
      (&[], &[]),
    )
    .await;

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
      let (files_before, dirs_before) = watcher.collect_time_info_entries();
      if matches!(
        find_entry(&files_before, &theme),
        Some(TimeInfoEntry::Entry {
          timestamp: 1_600_000_000_000,
          ..
        })
      ) && find_entry(&dirs_before, &nested).is_some()
      {
        break;
      }
      assert!(
        Instant::now() < deadline,
        "timed out waiting for initial nested context scan (linked={linked})"
      );
      tokio::time::sleep(Duration::from_millis(10)).await;
    }

    wait_for_recorded_path(&recorder, &ready_dir, "directory backfill acknowledgment").await;
    drain_event_queue(&templates, &recorder).await;

    fs::rename(&docs, &archived).expect("move intermediate docs directory away");
    watch_update(
      &watcher,
      &recorder,
      (&[], &[]),
      (&[], std::slice::from_ref(&views)),
      (&[], &[]),
    )
    .await;

    let (files_after, dirs_after) = watcher.collect_time_info_entries();
    assert_eq!(
      find_entry(&files_after, &theme),
      None,
      "moved-away leaf must not remain after nested context withdrawal (linked={linked})"
    );
    assert_eq!(
      find_entry(&dirs_after, &nested),
      None,
      "moved-away nested dir must not remain after nested context withdrawal (linked={linked})"
    );

    watch_update(
      &watcher,
      &recorder,
      (&[], &[]),
      (&[], &[templates, ready_dir]),
      (&[], &[]),
    )
    .await;
    assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
    watcher.close().await.expect("close watcher");
  }
}

/// Regression contract for #77: withdrawing missing paths under a watched
/// context must invoke the `ignored` predicate 0 times.
#[tokio::test]
async fn unwatching_missing_paths_under_context_invokes_ignored_zero_times() {
  rspack_watcher::testing::setup_test_fs_accuracy();
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let context = root.join("src");
  let retained = root.join("index.js");
  let old_mtime = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  fs::create_dir_all(&context).expect("create context");
  write_with_mtime(&retained, "export default 1;", old_mtime);

  let mut missing = Vec::new();
  for group in 0..8 {
    let dir = context.join(format!("g{group}"));
    fs::create_dir_all(&dir).expect("create group dir");
    for item in 0..32 {
      missing.push(dir.join(format!("m{item}.js")));
    }
  }

  let recording = Arc::new(AtomicBool::new(false));
  let calls = Arc::new(AtomicUsize::new(0));
  let rec_flag = Arc::clone(&recording);
  let call_counter = Arc::clone(&calls);
  let ignored = FsWatcherIgnored::Function(Arc::new(move |_path: String| {
    let rec = Arc::clone(&rec_flag);
    let cnt = Arc::clone(&call_counter);
    Box::pin(async move {
      if rec.load(Ordering::SeqCst) {
        cnt.fetch_add(1, Ordering::SeqCst);
      }
      false
    })
  }));

  let harness = ScanHarness::new(ignored, false);

  let initial = harness
    .update(
      (vec![intern(&retained)], vec![]),
      (vec![intern(&context)], vec![]),
      (missing.iter().map(intern).collect(), vec![]),
      SystemTime::now(),
    )
    .await
    .expect("register subscriptions");
  harness
    .scan_directory_tree(initial.dirs_to_scan, true, None)
    .await;

  recording.store(true, Ordering::SeqCst);
  harness.reset();
  let withdraw = harness
    .update(
      (vec![], vec![]),
      (vec![], vec![]),
      (vec![], missing.iter().map(intern).collect()),
      SystemTime::now(),
    )
    .await
    .expect("withdraw missing subscriptions");
  if !withdraw.dirs_to_scan.is_empty() {
    harness
      .scan_directory_tree(withdraw.dirs_to_scan, true, None)
      .await;
  }
  let unwatch_calls = calls.load(Ordering::SeqCst);
  assert_eq!(
    unwatch_calls, 0,
    "unwatching missing paths must invoke ignored 0 times, got {unwatch_calls}"
  );

  let (files, _) = harness.collect_time_info_entries();
  assert!(matches!(
    find_entry(&files, &retained),
    Some(TimeInfoEntry::Entry {
      timestamp: 1_600_000_000_000,
      ..
    })
  ));
  assert!(missing.iter().all(|p| find_entry(&files, p).is_none()));

  harness.reset();
  harness
    .update(
      (vec![], vec![intern(&retained)]),
      (vec![], vec![intern(&context)]),
      (vec![], vec![]),
      SystemTime::now(),
    )
    .await
    .expect("withdraw remaining subscriptions");
  assert_eq!(harness.watcher_counts(), (0, (0, 0)));
}

/// Regression contract for #78: unwatching a `files` subscription on a path
/// inside a symlinked package while retaining a `missing` subscription on that
/// same path must keep its file timestamp intact.
#[cfg(any(unix, windows))]
#[tokio::test]
async fn unwatching_file_while_retaining_missing_in_symlinked_package_keeps_timestamp() {
  rspack_watcher::testing::setup_test_fs_accuracy();
  let old_mtime = UNIX_EPOCH + Duration::from_millis(1_600_000_000_125);
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let templates = root.join("templates");
  let workspace = root.join("workspace-pkg");
  let pkg = templates.join("pkg");
  let physical_theme = workspace.join("theme");
  let theme = pkg.join("theme");

  fs::create_dir_all(&templates).expect("create templates");
  fs::create_dir_all(&workspace).expect("create workspace");
  write_with_mtime(&physical_theme, "workspace theme", old_mtime);
  symlink_dir(&workspace, &pkg).expect("symlink pkg");

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(15),
      follow_symlinks: false,
      ..Default::default()
    },
    Default::default(),
  );
  let recorder = Recorder::default();

  watch_update(
    &watcher,
    &recorder,
    (std::slice::from_ref(&theme), &[]),
    (std::slice::from_ref(&templates), &[]),
    (std::slice::from_ref(&theme), &[]),
  )
  .await;

  watch_update(
    &watcher,
    &recorder,
    (&[], std::slice::from_ref(&theme)),
    (&[], &[]),
    (&[], &[]),
  )
  .await;

  let (files, _) = watcher.collect_time_info_entries();
  assert!(
    matches!(
      find_entry(&files, &theme),
      Some(TimeInfoEntry::Entry {
        timestamp: 1_600_000_000_125,
        ..
      })
    ),
    "retained missing subscription in symlinked package must keep its timestamp: {files:?}"
  );

  watch_update(
    &watcher,
    &recorder,
    (&[], &[]),
    (&[], &[templates]),
    (&[], &[theme]),
  )
  .await;
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
  watcher.close().await.expect("close watcher");
}

/// Regression contract for #80: saving a nested file while the initial context
/// scan is awaiting `ignored` on that file must record the updated mtime and
/// not leave the snapshot stuck on the pre-save mtime.
#[tokio::test]
async fn saving_nested_context_file_during_initial_scan_ignored_records_new_mtime() {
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
  let pages = templates.join("pages");
  let home = pages.join("home.html");
  fs::create_dir_all(&pages).expect("create pages");
  write_with_mtime(&home, "version-1", old_mtime);

  let home_str = home.as_str().to_owned();
  let entered = Arc::new(Notify::new());
  let gate = ExplicitGate::new();
  let fired = Arc::new(AtomicBool::new(false));

  let entered_cb = Arc::clone(&entered);
  let gate_cb = Arc::clone(&gate);
  let fired_cb = Arc::clone(&fired);
  let match_path = home_str.clone();
  let ignored = FsWatcherIgnored::Function(Arc::new(move |path: String| {
    let entered = Arc::clone(&entered_cb);
    let gate = Arc::clone(&gate_cb);
    let fired = Arc::clone(&fired_cb);
    let match_path = match_path.clone();
    Box::pin(async move {
      if path == match_path && !fired.swap(true, Ordering::SeqCst) {
        entered.notify_one();
        gate.wait().await;
      }
      false
    })
  }));

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(20),
      follow_symlinks: false,
      ..Default::default()
    },
    ignored,
  );
  let recorder = Recorder::default();
  let release_gate = ReleaseOnDrop(Arc::clone(&gate));

  let watch_fut = watch_update(
    &watcher,
    &recorder,
    (&[], &[]),
    (std::slice::from_ref(&templates), &[]),
    (&[], &[]),
  );
  let trigger_save = async {
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
      .await
      .expect("initial context scan should enter ignored callback for nested template");
    write_with_mtime(&home, "version-2", new_mtime);
    drop(release_gate);
  };
  tokio::join!(watch_fut, trigger_save);

  let deadline = Instant::now() + Duration::from_secs(5);
  loop {
    let (files, _) = watcher.collect_time_info_entries();
    if matches!(
      find_entry(&files, &home),
      Some(TimeInfoEntry::Entry { timestamp, .. }) if *timestamp == new_mtime_ms
    ) {
      break;
    }
    assert!(
      Instant::now() < deadline,
      "nested template saved during initial scan ignored must reflect new mtime ({new_mtime_ms}): {files:?}"
    );
    tokio::time::sleep(Duration::from_millis(15)).await;
  }

  watch_update(
    &watcher,
    &recorder,
    (&[], &[]),
    (&[], &[templates]),
    (&[], &[]),
  )
  .await;
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
  watcher.close().await.expect("close watcher");
}

/// Regression contract for #81: an initially absent explicit context directory
/// that later appears as a directory symlink under `follow_symlinks: false`
/// must recover from `Null` and record its entries.
#[cfg(any(unix, windows))]
#[tokio::test]
async fn absent_explicit_context_appearing_as_directory_symlink_recovers_entries() {
  rspack_watcher::testing::setup_test_fs_accuracy();
  let old_mtime = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let workspace_templates = root.join("workspace-templates");
  let physical_page = workspace_templates.join("page.txt");
  let templates = root.join("templates");
  let logical_page = templates.join("page.txt");

  fs::create_dir_all(&workspace_templates).expect("create workspace templates");
  write_with_mtime(&physical_page, "workspace page", old_mtime);

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(20),
      follow_symlinks: false,
      ..Default::default()
    },
    Default::default(),
  );
  let recorder = Recorder::default();

  watch_update(
    &watcher,
    &recorder,
    (&[], &[]),
    (std::slice::from_ref(&templates), &[]),
    (&[], &[]),
  )
  .await;

  let (_, dirs_initial) = watcher.collect_time_info_entries();
  assert_eq!(
    find_entry(&dirs_initial, &templates),
    Some(&TimeInfoEntry::Null),
    "absent explicit context must initially report Null: {dirs_initial:?}"
  );

  symlink_dir(&workspace_templates, &templates).expect("create templates directory symlink");

  let templates_str = templates.as_str().to_owned();
  let deadline = Instant::now() + Duration::from_secs(5);
  loop {
    let (files, dirs) = watcher.collect_time_info_entries();
    let dir_recovered = matches!(
      find_entry(&dirs, &templates),
      Some(TimeInfoEntry::OnlySafeTimeEntry { .. })
    );
    let page_listed = matches!(
      find_entry(&files, &logical_page),
      Some(TimeInfoEntry::Entry {
        timestamp: 1_600_000_000_000,
        ..
      })
    );
    if dir_recovered && page_listed && recorder.contains(&templates_str) {
      break;
    }
    assert!(
      Instant::now() < deadline,
      "absent explicit context appearing as directory symlink must recover (dirs={dirs:?}, files={files:?})"
    );
    tokio::time::sleep(Duration::from_millis(15)).await;
  }

  watch_update(
    &watcher,
    &recorder,
    (&[], &[]),
    (&[], &[templates]),
    (&[], &[]),
  )
  .await;
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn collect_time_info_entries_derives_a_context_safe_time_from_its_files() {
  rspack_watcher::testing::setup_test_fs_accuracy();
  let tmp = tempfile::tempdir().expect("create context");
  let ctx = tmp
    .path()
    .canonicalize()
    .expect("resolve context")
    .assert_utf8();
  let file = ctx.join("inner");
  let hour = Duration::from_secs(3600);
  let file_mtime = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let start_time = file_mtime + hour;
  write_with_mtime(&file, "inner", file_mtime);
  set_dir_mtime(&ctx, file_mtime - hour);

  let analyzer = DirectoryAnalyzer::default();
  let changed = analyzer
    .register_and_scan_context(intern(&ctx), start_time)
    .await
    .expect("scan context");
  assert!(
    changed.is_empty(),
    "unexpected initial changes: {changed:?}"
  );

  let (files, directories) = analyzer.collect_time_info_entries();
  let Some(TimeInfoEntry::Entry { safe_time, .. }) = find_entry(&files, &file) else {
    panic!("missing scanned file entry: {files:?}");
  };
  assert!(
    (system_time_to_millis(file_mtime)..system_time_to_millis(start_time)).contains(safe_time)
  );
  assert_eq!(
    find_entry(&directories, &ctx),
    Some(&TimeInfoEntry::OnlySafeTimeEntry {
      safe_time: *safe_time
    })
  );
}

#[tokio::test]
async fn unwatching_directory_while_keeping_sibling_file_detects_pre_register_changes() {
  rspack_watcher::testing::setup_test_fs_accuracy();
  let aged = SystemTime::now() - Duration::from_secs(60);
  let aged_ms = system_time_to_millis(aged);

  for existing_before_round3 in [true, false] {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp
      .path()
      .canonicalize()
      .expect("canonicalize")
      .assert_utf8();
    let inputs = root.join("inputs");
    let keep = inputs.join("keep.txt");
    let setting = inputs.join("setting.txt");
    let setting_str = setting.as_str().to_owned();
    fs::create_dir(&inputs).expect("create inputs");
    write_with_mtime(&keep, "KEEP", aged);
    if existing_before_round3 {
      write_with_mtime(&setting, "OLD", aged);
    }

    let watcher = FsWatcher::new(Default::default(), Default::default());
    let recorder = Recorder::default();

    watch_update(
      &watcher,
      &recorder,
      (std::slice::from_ref(&keep), &[]),
      (std::slice::from_ref(&inputs), &[]),
      (&[], &[]),
    )
    .await;
    watch_update(
      &watcher,
      &recorder,
      (&[], &[]),
      (&[], std::slice::from_ref(&inputs)),
      (&[], &[]),
    )
    .await;

    tokio::time::sleep(Duration::from_millis(60)).await;
    recorder.0.lock().expect("lock recorder").clear();
    let round3_start = SystemTime::now();
    let round3_start_ms = system_time_to_millis(round3_start);
    tokio::time::sleep(Duration::from_millis(60)).await;

    fs::write(&setting, "NEW").expect("write NEW");
    tokio::time::sleep(Duration::from_millis(120)).await;

    assert!(
      !recorder.contains(&setting_str),
      "unsubscribed sibling file must not emit watcher events before registration (existing={existing_before_round3})"
    );

    let (added_files, added_missing) = if existing_before_round3 {
      (vec![intern(&setting)], Vec::new())
    } else {
      (Vec::new(), vec![intern(&setting)])
    };
    watcher
      .watch(
        (added_files.into_iter(), std::iter::empty()),
        (std::iter::empty(), std::iter::empty()),
        (added_missing.into_iter(), std::iter::empty()),
        round3_start,
        Box::new(recorder.clone()),
        Box::new(recorder.clone()),
      )
      .await;

    let deadline = Instant::now() + Duration::from_secs(5);
    while !recorder.contains(&setting_str) {
      assert!(
        Instant::now() < deadline,
        "registering pre-updated sibling file must emit change event (existing={existing_before_round3})"
      );
      tokio::time::sleep(Duration::from_millis(15)).await;
    }

    let (files, _) = watcher.collect_time_info_entries();
    assert!(
      matches!(
        find_entry(&files, &setting),
        Some(TimeInfoEntry::Entry {
          safe_time,
          timestamp,
          ..
        }) if *safe_time >= round3_start_ms && *timestamp > aged_ms
      ),
      "registered sibling file must carry the updated timestamp (existing={existing_before_round3}, files={files:?})"
    );
    watcher.close().await.expect("close watcher");
  }
}
