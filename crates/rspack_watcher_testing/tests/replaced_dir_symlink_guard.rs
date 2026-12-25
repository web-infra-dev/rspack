#![cfg(unix)]

use std::{
  fs,
  os::unix::fs::symlink,
  sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
  },
  time::{Duration, SystemTime},
};

use notify::{Event, EventKind, event::RemoveKind};
use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
use rspack_watcher::{
  FsEventKind, FsWatcherIgnored, TimeInfoEntries, TimeInfoEntry,
  testing::{AnalyzedEvents, DirectoryAnalyzer, setup_test_fs_accuracy},
};
use tokio::{
  sync::Notify,
  time::{Instant, sleep, timeout},
};

fn intern(path: impl AsRef<Path>) -> InternedPath {
  InternedPath::from(path.as_ref())
}

async fn wait_until(mut predicate: impl FnMut() -> bool, label: &str) {
  let deadline = Instant::now() + Duration::from_secs(5);
  while !predicate() {
    assert!(Instant::now() < deadline, "timed out waiting for {label}");
    sleep(Duration::from_millis(10)).await;
  }
}

fn snapshot_entry(entries: &TimeInfoEntries, path: &Path) -> Option<TimeInfoEntry> {
  entries
    .iter()
    .rev()
    .find(|(name, _)| Path::new(name) == path)
    .map(|(_, entry)| entry.clone())
}

fn is_present(entries: &TimeInfoEntries, path: &Path) -> bool {
  matches!(
    snapshot_entry(entries, path),
    Some(entry) if !matches!(entry, TimeInfoEntry::Null)
  )
}

fn safe_time_of(analyzer: &DirectoryAnalyzer, path: &Path) -> u64 {
  match snapshot_entry(&analyzer.collect_time_info_entries().1, path) {
    Some(TimeInfoEntry::OnlySafeTimeEntry { safe_time }) => safe_time,
    other => panic!("expected OnlySafeTimeEntry for {path}, got {other:?}"),
  }
}

fn gated_first_ignored(
  target_path: &Path,
) -> (FsWatcherIgnored, Arc<AtomicBool>, Arc<Notify>, Arc<Notify>) {
  let entered = Arc::new(Notify::new());
  let release = Arc::new(Notify::new());
  let armed = Arc::new(AtomicBool::new(false));
  let hit = Arc::new(AtomicBool::new(false));
  let target = target_path.to_string();
  let ignored = FsWatcherIgnored::Function(Arc::new({
    let (entered, release, armed) = (
      Arc::clone(&entered),
      Arc::clone(&release),
      Arc::clone(&armed),
    );
    move |path: String| {
      let hold =
        path == target && armed.load(Ordering::SeqCst) && !hit.swap(true, Ordering::SeqCst);
      let (entered, release) = (Arc::clone(&entered), Arc::clone(&release));
      Box::pin(async move {
        if hold {
          entered.notify_one();
          release.notified().await;
        }
        false
      })
    }
  }));
  (ignored, armed, entered, release)
}

async fn watch_and_scan(
  analyzer: &mut DirectoryAnalyzer,
  files: &[InternedPath],
  dirs: &[InternedPath],
  start_time: SystemTime,
) {
  analyzer
    .update(
      (files.to_vec(), Vec::new()),
      (dirs.to_vec(), Vec::new()),
      Default::default(),
    )
    .await
    .expect("watch update");
  analyzer.scan(start_time);
  wait_until(|| analyzer.is_idle(), "initial scans to settle").await;
  let _ = analyzer.drain_events();
}

async fn start_gated_watch(
  gate_target: &Path,
  files: &[InternedPath],
  dirs: &[InternedPath],
  start_time: SystemTime,
) -> (DirectoryAnalyzer, Arc<AtomicBool>, Arc<Notify>, Arc<Notify>) {
  let (ignored, armed, entered, release) = gated_first_ignored(gate_target);
  let mut analyzer = DirectoryAnalyzer::with_options(ignored, false);
  watch_and_scan(&mut analyzer, files, dirs, start_time).await;
  (analyzer, armed, entered, release)
}

fn has_dep(batches: &[AnalyzedEvents], path: &InternedPath, kind: FsEventKind) -> bool {
  batches
    .iter()
    .any(|batch| batch.dependencies.contains(&(path.clone(), kind)))
}

#[tokio::test]
async fn sync_parent_guard_tracks_dir_symlink_and_file_replacements() {
  setup_test_fs_accuracy();

  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let parent = root.join("parent");
  let ctx = parent.join("ctx");
  let target = root.join("target");
  let old = root.join("ctx.old");
  let aged = SystemTime::UNIX_EPOCH + Duration::from_secs(123);

  fs::create_dir_all(&ctx).expect("create ctx");
  fs::write(ctx.join("a.js"), "real").expect("write ctx/a.js");
  fs::create_dir_all(&target).expect("create target");
  fs::write(target.join("a.js"), "sym").expect("write target/a.js");
  for p in [ctx.join("a.js"), target.join("a.js")] {
    fs::File::open(p)
      .expect("open file")
      .set_modified(aged)
      .expect("set aged mtime");
  }

  let mut analyzer = DirectoryAnalyzer::with_follow_symlinks(false);
  watch_and_scan(
    &mut analyzer,
    &[],
    &[intern(&ctx)],
    SystemTime::now() + Duration::from_secs(60),
  )
  .await;

  assert_eq!(
    analyzer.dir_symlink_guard_state(&intern(&ctx)),
    Some((false, false))
  );
  assert_eq!(analyzer.dir_symlink_guard_state(&intern(&parent)), None);
  let w0 = analyzer.dir_watch_id(&intern(&ctx));

  // real dir -> symlink dir: updates is_symlink_dir, attaches ParentGuard, renews watch.
  fs::rename(&ctx, &old).expect("move ctx away");
  symlink(&target, &ctx).expect("replace ctx with symlink");
  analyzer.send_dir_self_removed(&intern(&ctx), &intern(&ctx), false);
  wait_until(
    || analyzer.dir_symlink_guard_state(&intern(&ctx)) == Some((true, true)) && analyzer.is_idle(),
    "real dir -> symlink dir transition",
  )
  .await;
  assert!(analyzer.dir_symlink_guard_state(&intern(&parent)).is_some());
  assert_ne!(analyzer.dir_watch_id(&intern(&ctx)), w0);
  let _ = analyzer.drain_events();

  // symlink dir -> regular file: emits Remove, keeps ParentGuard, sets Null snapshot.
  fs::remove_file(&ctx).expect("unlink symlink ctx");
  fs::write(&ctx, "file").expect("replace ctx with regular file");
  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::File)).add_path(ctx.as_std_path().to_path_buf()),
  );
  wait_until(
    || {
      analyzer.is_idle()
        && snapshot_entry(&analyzer.collect_time_info_entries().1, &ctx)
          == Some(TimeInfoEntry::Null)
    },
    "symlink dir -> regular file transition",
  )
  .await;
  let batches = analyzer.drain_events();
  assert!(has_dep(&batches, &intern(&ctx), FsEventKind::Remove));
  assert!(matches!(
    analyzer.dir_symlink_guard_state(&intern(&ctx)),
    Some((_, true))
  ));

  // regular file -> real dir: recovers DirNode and releases ParentGuard.
  fs::remove_file(&ctx).expect("remove regular file ctx");
  fs::create_dir(&ctx).expect("recreate real dir ctx");
  analyzer.on_native_event(
    Event::new(EventKind::Create(notify::event::CreateKind::Folder))
      .add_path(ctx.as_std_path().to_path_buf()),
  );
  wait_until(
    || {
      analyzer.dir_symlink_guard_state(&intern(&ctx)) == Some((false, false)) && analyzer.is_idle()
    },
    "regular file -> real dir recovery",
  )
  .await;
  assert_eq!(analyzer.dir_symlink_guard_state(&intern(&parent)), None);

  // file-only watch under replaced dir keeps ParentGuard synced and resets aged mtime baseline.
  let file = ctx.join("a.js");
  fs::write(&file, "real-aged").expect("write ctx/a.js");
  fs::File::open(&file)
    .expect("open ctx/a.js")
    .set_modified(aged)
    .expect("set aged mtime");
  let mut file_analyzer = DirectoryAnalyzer::with_follow_symlinks(false);
  watch_and_scan(
    &mut file_analyzer,
    &[intern(&file)],
    &[],
    SystemTime::now() + Duration::from_secs(60),
  )
  .await;
  assert_eq!(
    file_analyzer.dir_symlink_guard_state(&intern(&ctx)),
    Some((false, false))
  );

  fs::remove_dir_all(&ctx).expect("remove real dir ctx");
  symlink(&target, &ctx).expect("replace ctx with symlink");
  file_analyzer.send_dir_self_removed(&intern(&ctx), &intern(&ctx), false);
  wait_until(
    || {
      file_analyzer.dir_symlink_guard_state(&intern(&ctx)) == Some((true, true))
        && file_analyzer.is_idle()
    },
    "file-only replaced dir -> symlink dir",
  )
  .await;
  let batches = file_analyzer.drain_events();
  assert!(has_dep(&batches, &intern(&file), FsEventKind::Change));
}

#[tokio::test]
async fn parent_guard_release_defers_while_parent_stat_is_in_flight() {
  setup_test_fs_accuracy();

  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let parent = root.join("parent");
  let ctx = parent.join("ctx");
  let old = root.join("old");
  let staged = root.join("staged");

  fs::create_dir_all(&parent).expect("create parent");
  fs::create_dir(&old).expect("create old");
  fs::create_dir(&staged).expect("create staged");
  for dir in [&old, &staged] {
    fs::File::open(dir)
      .expect("open dir")
      .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(123))
      .expect("age dir");
  }
  symlink(&old, &ctx).expect("create symlink ctx");

  let (ignored, armed, entered, release) = gated_first_ignored(&ctx);
  let mut analyzer = DirectoryAnalyzer::with_options(ignored, false);
  watch_and_scan(&mut analyzer, &[], &[intern(&ctx)], SystemTime::now()).await;

  let before_safe = safe_time_of(&analyzer, &ctx);
  assert_eq!(
    analyzer.dir_symlink_guard_state(&intern(&ctx)),
    Some((true, true))
  );

  // Replace symlink with empty real dir, then block parent's explicit_remove stat.
  armed.store(true, Ordering::SeqCst);
  fs::remove_file(&ctx).expect("unlink symlink ctx");
  fs::rename(&staged, &ctx).expect("move staged real dir into ctx");
  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::File)).add_path(ctx.as_std_path().to_path_buf()),
  );
  timeout(Duration::from_secs(5), entered.notified())
    .await
    .expect("parent explicit_remove stat gate must fire");

  // Even if DirSelfRemoved fires now, ParentGuard must stay attached while parent stat is in flight.
  analyzer.send_dir_self_removed(&intern(&ctx), &intern(&ctx), false);
  wait_until(
    || analyzer.dir_symlink_guard_state(&intern(&ctx)) == Some((false, true)),
    "is_symlink_dir updated while ParentGuard deferred",
  )
  .await;
  assert!(analyzer.dir_symlink_guard_state(&intern(&parent)).is_some());

  sleep(Duration::from_millis(20)).await;
  release.notify_one();
  wait_until(
    || {
      analyzer.dir_symlink_guard_state(&intern(&ctx)) == Some((false, false)) && analyzer.is_idle()
    },
    "ParentGuard released after parent stat completes",
  )
  .await;
  assert_eq!(analyzer.dir_symlink_guard_state(&intern(&parent)), None);
  assert!(safe_time_of(&analyzer, &ctx) > before_safe);
  let batches = analyzer.drain_events();
  assert!(has_dep(&batches, &intern(&ctx), FsEventKind::Remove));
  assert!(has_dep(&batches, &intern(&ctx), FsEventKind::Change));
}

#[tokio::test]
async fn refresh_replaced_dir_subtree_detaches_nested_and_explicit_descendants() {
  setup_test_fs_accuracy();

  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let ctx = root.join("parent/ctx");
  let implicit_sub = ctx.join("implicit_sub");
  let explicit_sub = ctx.join("explicit_sub");
  let old = root.join("old");
  let staged = root.join("staged");

  fs::create_dir_all(ctx.parent().expect("parent")).expect("create parent");
  for sub in ["implicit_sub", "explicit_sub"] {
    fs::create_dir_all(old.join(sub)).expect("create old sub");
    fs::write(old.join(sub).join("old.js"), "old").expect("write old.js");
    fs::create_dir_all(staged.join(sub)).expect("create staged sub");
    fs::write(staged.join(sub).join("new.js"), "new").expect("write new.js");
  }
  symlink(&old, &ctx).expect("create symlink ctx");

  let mut analyzer = DirectoryAnalyzer::with_follow_symlinks(false);
  watch_and_scan(
    &mut analyzer,
    &[],
    &[intern(&ctx), intern(&explicit_sub)],
    SystemTime::now() + Duration::from_secs(60),
  )
  .await;

  let w_ctx = analyzer.dir_watch_id(&intern(&ctx));
  let w_imp = analyzer.dir_watch_id(&intern(&implicit_sub));
  let w_exp = analyzer.dir_watch_id(&intern(&explicit_sub));
  assert!(w_ctx.is_some() && w_imp.is_some() && w_exp.is_some());

  fs::remove_file(&ctx).expect("unlink symlink ctx");
  fs::rename(&staged, &ctx).expect("move staged real dir into ctx");
  analyzer.send_dir_self_removed(&intern(&ctx), &intern(&ctx), false);
  wait_until(
    || {
      analyzer.dir_symlink_guard_state(&intern(&ctx)) == Some((false, false)) && analyzer.is_idle()
    },
    "subtree refreshed after replacement",
  )
  .await;

  assert_ne!(analyzer.dir_watch_id(&intern(&ctx)), w_ctx);
  assert_ne!(analyzer.dir_watch_id(&intern(&implicit_sub)), w_imp);
  assert_ne!(analyzer.dir_watch_id(&intern(&explicit_sub)), w_exp);
  let (files, _) = analyzer.collect_time_info_entries();
  assert!(is_present(&files, &implicit_sub.join("new.js")));
  assert!(is_present(&files, &explicit_sub.join("new.js")));
  assert!(!is_present(&files, &implicit_sub.join("old.js")));
  assert!(!is_present(&files, &explicit_sub.join("old.js")));
}

#[tokio::test]
async fn parent_explicit_remove_coordinates_dir_self_removed_single_transition() {
  setup_test_fs_accuracy();

  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let parent = root.join("parent");
  let ctx = parent.join("ctx");
  let old = root.join("old");
  let staged = root.join("staged");
  let staged_two = root.join("staged_two");

  fs::create_dir_all(&parent).expect("create parent");
  for dir in [&old, &staged, &staged_two] {
    fs::create_dir_all(dir.join("sub")).expect("create sub");
    fs::File::open(dir)
      .expect("open dir")
      .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(123))
      .expect("age dir");
  }
  symlink(&old, &ctx).expect("create symlink ctx");

  let (ignored, armed, entered, release) = gated_first_ignored(&ctx);
  let mut analyzer = DirectoryAnalyzer::with_options(ignored, false);
  watch_and_scan(&mut analyzer, &[], &[intern(&ctx)], SystemTime::now()).await;

  let w0 = analyzer.dir_watch_id(&intern(&ctx));

  // Case A: Remove event routes both parent Entry(Remove) and DirSelfRemoved(parent_explicit_remove: true).
  armed.store(true, Ordering::SeqCst);
  fs::remove_file(&ctx).expect("unlink symlink ctx");
  fs::rename(&staged, &ctx).expect("move staged into ctx");
  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::File)).add_path(ctx.as_std_path().to_path_buf()),
  );
  timeout(Duration::from_secs(5), entered.notified())
    .await
    .expect("parent explicit_remove stat must fire");

  // Coordinated DirSelfRemoved must be skipped before refreshing ctx or emitting anything.
  assert_eq!(analyzer.dir_watch_id(&intern(&ctx)), w0);
  assert_eq!(
    analyzer.dir_symlink_guard_state(&intern(&ctx)),
    Some((true, true))
  );
  assert!(analyzer.drain_events().is_empty());

  release.notify_one();
  wait_until(
    || {
      analyzer.dir_symlink_guard_state(&intern(&ctx)) == Some((false, false)) && analyzer.is_idle()
    },
    "coordinated replacement completed",
  )
  .await;
  let w1 = analyzer.dir_watch_id(&intern(&ctx));
  assert_ne!(w1, w0);
  let batches = analyzer.drain_events();
  let sub = ctx.join("sub");
  let deps: Vec<_> = batches.iter().flat_map(|b| &b.dependencies).collect();
  let raw_sub_count = batches
    .iter()
    .flat_map(|b| &b.raw)
    .filter(|(p, _)| *p == intern(&sub))
    .count();
  let ctx_removes = deps
    .iter()
    .filter(|(p, k)| *p == intern(&ctx) && *k == FsEventKind::Remove)
    .count();
  assert_eq!(
    ctx_removes, 1,
    "coordinated transition must remove ctx once: {deps:?}"
  );
  assert_eq!(
    raw_sub_count, 1,
    "coordinated transition must report subdir once: {deps:?}"
  );

  // Case B: Once parent is unwatched, Remove(Folder) has parent_explicit_remove == false so self handles it.
  fs::remove_dir_all(&ctx).expect("remove real dir ctx");
  fs::rename(&staged_two, &ctx).expect("move staged_two into ctx");
  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(ctx.as_std_path().to_path_buf()),
  );
  wait_until(
    || analyzer.dir_watch_id(&intern(&ctx)) != w1 && analyzer.is_idle(),
    "uncoordinated DirSelfRemoved refreshes watch directly",
  )
  .await;
}

#[tokio::test]
async fn stale_async_dir_self_removed_dropped_and_shared_target_remove_preserved() {
  setup_test_fs_accuracy();

  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let parent = root.join("parent");
  let ctx = parent.join("ctx");
  let old = root.join("old");
  let staged = root.join("staged");
  let input_js = ctx.join("sub/input.js");

  fs::create_dir_all(&parent).expect("create parent");
  fs::create_dir(&old).expect("create old");
  fs::create_dir_all(staged.join("sub")).expect("create staged/sub");
  fs::write(staged.join("sub/input.js"), "staged").expect("write staged/sub/input.js");
  symlink(&old, &ctx).expect("create symlink ctx");

  let (ignored, armed, entered, release) = gated_first_ignored(&ctx);
  let mut analyzer = DirectoryAnalyzer::with_options(ignored, false);
  watch_and_scan(&mut analyzer, &[], &[intern(&ctx)], SystemTime::now()).await;
  let w_old = analyzer.dir_watch_id(&intern(&ctx));

  // Part A: Start async DirSelfRemoved capturing w_old and stall it in ignored.
  armed.store(true, Ordering::SeqCst);
  analyzer.send_dir_self_removed(&intern(&ctx), &intern(&ctx), false);
  timeout(Duration::from_secs(5), entered.notified())
    .await
    .expect("stale async DirSelfRemoved gate must fire");

  // Perform swap and let parent's explicit_remove recover ctx with w_new != w_old.
  fs::remove_file(&ctx).expect("unlink symlink ctx");
  fs::rename(&staged, &ctx).expect("move staged into ctx");
  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::File)).add_path(ctx.as_std_path().to_path_buf()),
  );
  wait_until(
    || {
      analyzer.is_idle()
        && analyzer.dir_watch_id(&intern(&ctx)) != w_old
        && is_present(&analyzer.collect_time_info_entries().0, &input_js)
    },
    "parent stat recovery before delayed DirSelfRemoved completes",
  )
  .await;
  let w_new = analyzer.dir_watch_id(&intern(&ctx));
  let safe_after_swap = safe_time_of(&analyzer, &ctx);
  let _ = analyzer.drain_events();

  // Release stale EngineMsg::DirSelfRemoved; OsWatchId mismatch must drop it completely.
  sleep(Duration::from_millis(20)).await;
  release.notify_one();
  sleep(Duration::from_millis(40)).await;
  assert!(analyzer.drain_events().is_empty());
  assert_eq!(analyzer.dir_watch_id(&intern(&ctx)), w_new);
  assert_eq!(safe_time_of(&analyzer, &ctx), safe_after_swap);
  assert!(is_present(
    &analyzer.collect_time_info_entries().0,
    &input_js
  ));

  // Part B: Shared symlink target removal must not be skipped even when external parent emits Remove.
  let external = root.join("external");
  let pkg = external.join("pkg");
  let app = root.join("app");
  let link = app.join("link");
  let other = app.join("other");
  let staged_link = root.join("staged_link");

  fs::create_dir_all(&pkg).expect("create external/pkg");
  fs::write(pkg.join("file.js"), "v1").expect("write external/pkg/file.js");
  fs::create_dir_all(&app).expect("create app");
  fs::create_dir_all(&staged_link).expect("create staged_link");
  fs::write(staged_link.join("new.js"), "new").expect("write staged_link/new.js");
  symlink(&pkg, &link).expect("create app/link");
  symlink(&pkg, &other).expect("create app/other");

  let mut shared = DirectoryAnalyzer::with_follow_symlinks(false);
  watch_and_scan(
    &mut shared,
    &[],
    &[intern(&external), intern(&link), intern(&other)],
    SystemTime::now() + Duration::from_secs(60),
  )
  .await;

  fs::remove_file(&link).expect("unlink app/link");
  fs::rename(&staged_link, &link).expect("replace app/link with real dir");
  shared.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::File)).add_path(link.as_std_path().to_path_buf()),
  );
  wait_until(
    || shared.dir_symlink_guard_state(&intern(&link)) == Some((false, false)) && shared.is_idle(),
    "app/link replaced while app/other stays guarded",
  )
  .await;
  assert_eq!(
    shared.dir_symlink_guard_state(&intern(&other)),
    Some((true, true))
  );
  assert!(shared.dir_symlink_guard_state(&intern(&app)).is_some());
  let _ = shared.drain_events();

  fs::remove_dir_all(&pkg).expect("remove external/pkg");
  shared.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(pkg.as_std_path().to_path_buf()),
  );
  wait_until(
    || {
      shared.is_idle()
        && snapshot_entry(&shared.collect_time_info_entries().1, &other)
          == Some(TimeInfoEntry::Null)
    },
    "deleting shared target external/pkg removes alias app/other",
  )
  .await;
  let batches = shared.drain_events();
  assert!(has_dep(&batches, &intern(&other), FsEventKind::Remove));
}

#[tokio::test]
async fn parent_teardown_hands_off_pending_explicit_remove_to_surviving_dirs() {
  setup_test_fs_accuracy();

  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let parent = root.join("parent");
  let sibling = parent.join("sibling.js");
  let ctx = parent.join("ctx");
  let old = root.join("old");
  let staged = root.join("staged");
  let staged_recheck = root.join("staged_recheck");

  fs::create_dir_all(&ctx).expect("create ctx");
  fs::write(&sibling, "sibling").expect("write sibling");
  fs::write(ctx.join("old.js"), "old").expect("write old.js");
  fs::create_dir_all(&staged).expect("create staged");
  fs::write(staged.join("new.js"), "new").expect("write new.js");
  fs::create_dir_all(&staged_recheck).expect("create staged_recheck");
  fs::write(staged_recheck.join("v2.js"), "v2").expect("write v2.js");

  // 1. In-flight explicit_remove on parent hands off to surviving ctx when sibling is withdrawn.
  let future = SystemTime::now() + Duration::from_secs(60);
  let (mut analyzer, armed, entered, release) =
    start_gated_watch(&ctx, &[intern(&sibling)], &[intern(&ctx)], future).await;
  let w0 = analyzer.dir_watch_id(&intern(&ctx));

  armed.store(true, Ordering::SeqCst);
  fs::rename(&ctx, &old).expect("move ctx away");
  fs::rename(&staged, &ctx).expect("move staged into ctx");
  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(ctx.as_std_path().to_path_buf()),
  );
  timeout(Duration::from_secs(5), entered.notified())
    .await
    .expect("parent explicit_remove stat must fire");
  assert_eq!(analyzer.dir_watch_id(&intern(&ctx)), w0);

  analyzer
    .watch_update(
      (vec![], vec![intern(&sibling)]),
      Default::default(),
      Default::default(),
    )
    .await;
  assert_eq!(analyzer.dir_symlink_guard_state(&intern(&parent)), None);
  wait_until(
    || {
      analyzer.is_idle()
        && analyzer.dir_watch_id(&intern(&ctx)) != w0
        && is_present(&analyzer.collect_time_info_entries().0, &ctx.join("new.js"))
    },
    "surviving ctx refreshed after parent teardown",
  )
  .await;
  assert!(!is_present(
    &analyzer.collect_time_info_entries().0,
    &ctx.join("old.js")
  ));
  let _ = analyzer.drain_events();
  release.notify_one();
  sleep(Duration::from_millis(20)).await;
  assert!(analyzer.drain_events().is_empty());
  assert_eq!(analyzer.dir_symlink_guard_state(&intern(&parent)), None);

  // 2. Explicit remove coalesced into an in-flight Change stat recheck also hands off cleanly.
  let (mut recheck_analyzer, armed2, entered2, release2) =
    start_gated_watch(&ctx, &[intern(&sibling)], &[intern(&ctx)], future).await;
  let w1 = recheck_analyzer.dir_watch_id(&intern(&ctx));

  armed2.store(true, Ordering::SeqCst);
  recheck_analyzer.on_native_event(
    Event::new(EventKind::Modify(notify::event::ModifyKind::Data(
      notify::event::DataChange::Any,
    )))
    .add_path(ctx.as_std_path().to_path_buf()),
  );
  timeout(Duration::from_secs(5), entered2.notified())
    .await
    .expect("in-flight normal stat must fire");

  fs::remove_dir_all(&ctx).expect("remove ctx");
  fs::rename(&staged_recheck, &ctx).expect("move staged_recheck into ctx");
  recheck_analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(ctx.as_std_path().to_path_buf()),
  );
  recheck_analyzer
    .watch_update(
      (vec![], vec![intern(&sibling)]),
      Default::default(),
      Default::default(),
    )
    .await;
  assert_eq!(
    recheck_analyzer.dir_symlink_guard_state(&intern(&parent)),
    None
  );
  wait_until(
    || {
      recheck_analyzer.is_idle()
        && recheck_analyzer.dir_watch_id(&intern(&ctx)) != w1
        && is_present(
          &recheck_analyzer.collect_time_info_entries().0,
          &ctx.join("v2.js"),
        )
    },
    "surviving ctx refreshed when explicit_remove coalesced into recheck",
  )
  .await;
  let _ = recheck_analyzer.drain_events();
  release2.notify_one();
  sleep(Duration::from_millis(20)).await;
  assert!(recheck_analyzer.drain_events().is_empty());

  // 3. Replacing an ancestor under parent hands off to surviving descendant dir.
  let anc = parent.join("a");
  let nested_ctx = anc.join("b/ctx");
  let anc_old = root.join("a.old");
  let target = root.join("sym_target");
  fs::create_dir_all(&nested_ctx).expect("create parent/a/b/ctx");
  fs::write(nested_ctx.join("old.js"), "old").expect("write nested old.js");
  fs::create_dir_all(&target).expect("create sym_target");
  fs::write(target.join("sym.js"), "sym").expect("write sym.js");

  let (anc_analyzer, armed3, entered3, release3) =
    start_gated_watch(&anc, &[intern(&sibling)], &[intern(&nested_ctx)], future).await;
  armed3.store(true, Ordering::SeqCst);
  fs::rename(&anc, &anc_old).expect("move ancestor away");
  fs::create_dir_all(anc.join("b")).expect("recreate ancestor/b");
  symlink(&target, &nested_ctx).expect("replace nested_ctx with symlink");
  anc_analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(anc.as_std_path().to_path_buf()),
  );
  timeout(Duration::from_secs(5), entered3.notified())
    .await
    .expect("ancestor explicit_remove stat must fire");
  anc_analyzer
    .watch_update(
      (vec![], vec![intern(&sibling)]),
      Default::default(),
      Default::default(),
    )
    .await;
  wait_until(
    || {
      anc_analyzer.is_idle()
        && anc_analyzer.dir_symlink_guard_state(&intern(&nested_ctx)) == Some((true, true))
        && is_present(
          &anc_analyzer.collect_time_info_entries().0,
          &nested_ctx.join("sym.js"),
        )
    },
    "surviving descendant refreshed after parent teardown",
  )
  .await;
  release3.notify_one();

  // 4. Withdrawing both sibling and ctx in the same batch emits nothing after teardown.
  let (mut same_batch, armed4, entered4, release4) =
    start_gated_watch(&ctx, &[intern(&sibling)], &[intern(&ctx)], future).await;
  armed4.store(true, Ordering::SeqCst);
  same_batch.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(ctx.as_std_path().to_path_buf()),
  );
  timeout(Duration::from_secs(5), entered4.notified())
    .await
    .expect("same-batch explicit_remove stat must fire");
  same_batch
    .watch_update(
      (vec![], vec![intern(&sibling)]),
      (vec![], vec![intern(&ctx)]),
      Default::default(),
    )
    .await;
  assert_eq!(same_batch.dir_symlink_guard_state(&intern(&parent)), None);
  assert_eq!(same_batch.dir_symlink_guard_state(&intern(&ctx)), None);
  let _ = same_batch.drain_events();
  release4.notify_one();
  sleep(Duration::from_millis(20)).await;
  assert!(same_batch.drain_events().is_empty());
}
