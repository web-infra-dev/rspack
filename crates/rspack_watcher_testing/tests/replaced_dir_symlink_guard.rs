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

fn dir_safe_time_of(analyzer: &DirectoryAnalyzer, path: &Path) -> u64 {
  match snapshot_entry(&analyzer.collect_time_info_entries().1, path) {
    Some(TimeInfoEntry::OnlySafeTimeEntry { safe_time }) => safe_time,
    other => panic!("expected OnlySafeTimeEntry for {path}, got {other:?}"),
  }
}

fn file_safe_time_of(analyzer: &DirectoryAnalyzer, path: &Path) -> u64 {
  match snapshot_entry(&analyzer.collect_time_info_entries().0, path) {
    Some(TimeInfoEntry::Entry { safe_time, .. }) => safe_time,
    other => panic!("expected Entry for {path}, got {other:?}"),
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
  analyzer.send_dir_self_removed(&intern(&ctx), &intern(&ctx));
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

  // regular file -> real dir via Entry Create: recovers DirNode synchronously and releases ParentGuard.
  fs::remove_file(&ctx).expect("remove regular file ctx");
  fs::create_dir(&ctx).expect("recreate real dir ctx");
  analyzer.on_native_event(
    Event::new(EventKind::Create(notify::event::CreateKind::Any))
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
  file_analyzer.send_dir_self_removed(&intern(&ctx), &intern(&ctx));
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
async fn empty_symlink_dir_replaced_with_empty_real_dir_syncs_in_one_event() {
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

  // Even when ignored is async and stalled, parent-guarded dir transition must decide synchronously
  // without awaiting parent's JS ignored check.
  let (mut analyzer, armed, _entered, _release) =
    start_gated_watch(&ctx, &[], &[intern(&ctx)], SystemTime::now()).await;

  let before_safe = dir_safe_time_of(&analyzer, &ctx);
  assert_eq!(
    analyzer.dir_symlink_guard_state(&intern(&ctx)),
    Some((true, true))
  );

  sleep(Duration::from_millis(20)).await;
  armed.store(true, Ordering::SeqCst);
  fs::remove_file(&ctx).expect("unlink symlink ctx");
  fs::rename(&staged, &ctx).expect("move staged real dir into ctx");
  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::File)).add_path(ctx.as_std_path().to_path_buf()),
  );
  wait_until(
    || {
      analyzer.dir_symlink_guard_state(&intern(&ctx)) == Some((false, false))
        && analyzer.dir_symlink_guard_state(&intern(&parent)).is_none()
        && analyzer.is_idle()
    },
    "empty symlink swap settles synchronously and releases ParentGuard",
  )
  .await;
  assert!(dir_safe_time_of(&analyzer, &ctx) > before_safe);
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
  analyzer.send_dir_self_removed(&intern(&ctx), &intern(&ctx));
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
async fn path_removed_coordinates_parent_and_self_and_preserves_unparented_self() {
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

  let mut analyzer = DirectoryAnalyzer::with_follow_symlinks(false);
  watch_and_scan(&mut analyzer, &[], &[intern(&ctx)], SystemTime::now()).await;
  let w0 = analyzer.dir_watch_id(&intern(&ctx));

  // Case A: Single PathRemoved carries both parent (ParentGuard) and self (ctx); runs once.
  fs::remove_file(&ctx).expect("unlink symlink ctx");
  fs::rename(&staged, &ctx).expect("move staged into ctx");
  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::File)).add_path(ctx.as_std_path().to_path_buf()),
  );
  wait_until(
    || {
      analyzer.dir_symlink_guard_state(&intern(&ctx)) == Some((false, false))
        && analyzer.dir_symlink_guard_state(&intern(&parent)).is_none()
        && analyzer.is_idle()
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
  assert_eq!(ctx_removes, 1, "must remove ctx once: {deps:?}");
  assert_eq!(raw_sub_count, 1, "must report subdir once: {deps:?}");

  // Case B: Once parent is unwatched, Remove(Folder) has empty parent_dirs so self refreshes ctx.
  fs::remove_dir_all(&ctx).expect("remove real dir ctx");
  fs::rename(&staged_two, &ctx).expect("move staged_two into ctx");
  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(ctx.as_std_path().to_path_buf()),
  );
  wait_until(
    || analyzer.dir_watch_id(&intern(&ctx)) != w1 && analyzer.is_idle(),
    "unparented self PathRemoved refreshes watch",
  )
  .await;
}

#[tokio::test]
async fn shared_symlink_target_remove_and_ignored_entry_filtering_preserved() {
  setup_test_fs_accuracy();

  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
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
  assert!(has_dep(
    &shared.drain_events(),
    &intern(&other),
    FsEventKind::Remove
  ));

  // Unwatched entries under a watched parent keep async `ignored` filtering semantics on Remove.
  let ignored_dir = external.join("ignored_dir");
  fs::create_dir_all(&ignored_dir).expect("create ignored_dir");
  let ignored_match = ignored_dir.to_string();
  let mut filtered = DirectoryAnalyzer::with_options(
    FsWatcherIgnored::Function(Arc::new(move |path: String| {
      let skip = path == ignored_match;
      Box::pin(async move { skip })
    })),
    false,
  );
  watch_and_scan(
    &mut filtered,
    &[],
    &[intern(&external)],
    SystemTime::now() + Duration::from_secs(60),
  )
  .await;
  fs::remove_dir(&ignored_dir).expect("remove ignored_dir");
  filtered.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::Folder))
      .add_path(ignored_dir.as_std_path().to_path_buf()),
  );
  wait_until(|| filtered.is_idle(), "ignored entry remove stat finishes").await;
  assert!(filtered.drain_events().is_empty());
}

#[tokio::test]
async fn split_unwatch_and_fresh_rebind_do_not_miss_or_misreport() {
  setup_test_fs_accuracy();

  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let future = SystemTime::now() + Duration::from_secs(60);
  let aged = SystemTime::UNIX_EPOCH + Duration::from_secs(123);

  // 1. Repro 303 (split unwatch): keep ctx/sub while withdrawing sibling.js first, then ctx.
  let p303 = root.join("r303");
  let sib303 = p303.join("parent/sibling.js");
  let ctx303 = p303.join("parent/ctx");
  let sub303 = ctx303.join("sub");
  let staged303 = p303.join("staged");
  fs::create_dir_all(&sub303).expect("create 303 sub");
  fs::write(&sib303, "sibling").expect("write 303 sibling");
  fs::write(sub303.join("old.js"), "old").expect("write 303 old.js");
  fs::create_dir_all(staged303.join("sub")).expect("create 303 staged/sub");
  fs::write(staged303.join("sub/new.js"), "new").expect("write 303 new.js");

  let (a303, armed303, entered303, release303) = start_gated_watch(
    &ctx303,
    &[intern(&sib303)],
    &[intern(&ctx303), intern(&sub303)],
    future,
  )
  .await;
  let w_sub0 = a303.dir_watch_id(&intern(&sub303));
  armed303.store(true, Ordering::SeqCst);
  fs::rename(&ctx303, p303.join("old")).expect("move 303 ctx away");
  fs::rename(&staged303, &ctx303).expect("move 303 staged into ctx");
  a303.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(ctx303.as_std_path().to_path_buf()),
  );
  timeout(Duration::from_secs(5), entered303.notified())
    .await
    .expect("303 parent stat reaches gate");

  a303
    .watch_update(
      (vec![], vec![intern(&sib303)]),
      Default::default(),
      Default::default(),
    )
    .await;
  a303
    .watch_update(
      Default::default(),
      (vec![], vec![intern(&ctx303)]),
      Default::default(),
    )
    .await;
  release303.notify_one();
  wait_until(
    || {
      a303.is_idle()
        && a303.dir_watch_id(&intern(&sub303)) != w_sub0
        && is_present(&a303.collect_time_info_entries().0, &sub303.join("new.js"))
    },
    "303 surviving ctx/sub refreshed despite split unwatch",
  )
  .await;
  assert!(!is_present(
    &a303.collect_time_info_entries().0,
    &sub303.join("old.js")
  ));
  assert_eq!(a303.dir_symlink_guard_state(&intern(&ctx303)), None);
  assert_eq!(
    a303.dir_symlink_guard_state(&intern(p303.join("parent"))),
    None
  );

  // 2. Repro 304 (fresh) and switch.rs (prior ctx/previous.js, withdraw & keep sibling):
  // stale parent stat must not sweep or advance safe_time for newly subscribed ctx/sub/new.js.
  for (idx, (with_previous, keep_sibling)) in [(false, false), (true, false), (true, true)]
    .into_iter()
    .enumerate()
  {
    let base = root.join(format!("r304_{idx}"));
    let sib = base.join("parent/sibling.js");
    let ctx = base.join("parent/ctx");
    let previous = ctx.join("previous.js");
    let new_file = ctx.join("sub/new.js");
    let staged = base.join("staged");
    fs::create_dir_all(ctx.join("sub")).expect("create sub");
    fs::write(&sib, "sibling").expect("write sibling");
    fs::write(ctx.join("sub/old.js"), "old").expect("write old.js");
    if with_previous {
      fs::write(&previous, "previous").expect("write previous.js");
    }
    fs::create_dir_all(staged.join("sub")).expect("create staged/sub");
    fs::write(staged.join("sub/new.js"), "new").expect("write staged new.js");
    fs::File::open(staged.join("sub/new.js"))
      .expect("open new.js")
      .set_modified(aged)
      .expect("age new.js");

    let initial_files = if with_previous {
      vec![intern(&sib), intern(&previous)]
    } else {
      vec![intern(&sib)]
    };
    let (mut analyzer, armed, entered, release) =
      start_gated_watch(&ctx, &initial_files, &[], SystemTime::now()).await;

    armed.store(true, Ordering::SeqCst);
    fs::rename(&ctx, base.join("old")).expect("move ctx away");
    fs::rename(&staged, &ctx).expect("move staged into ctx");
    analyzer.on_native_event(
      Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(ctx.as_std_path().to_path_buf()),
    );
    timeout(Duration::from_secs(5), entered.notified())
      .await
      .expect("stale parent stat reaches gate");

    let mut remove_files = Vec::new();
    if !keep_sibling {
      remove_files.push(intern(&sib));
    }
    if with_previous {
      remove_files.push(intern(&previous));
    }
    analyzer
      .watch_update(
        (vec![intern(&new_file)], remove_files),
        Default::default(),
        Default::default(),
      )
      .await;
    wait_until(
      || is_present(&analyzer.collect_time_info_entries().0, &new_file),
      "newly subscribed ctx/sub/new.js scanned",
    )
    .await;
    let safe_before = file_safe_time_of(&analyzer, &new_file);
    let _ = analyzer.drain_events();

    release.notify_one();
    wait_until(|| analyzer.is_idle(), "stale parent stat finishes").await;
    assert!(
      analyzer.drain_events().is_empty(),
      "stale parent stat must not misreport new.js (with_previous={with_previous}, keep_sibling={keep_sibling})"
    );
    assert_eq!(file_safe_time_of(&analyzer, &new_file), safe_before);
  }

  // 3. Replacing an ancestor under parent synchronously refreshes surviving descendant dir.
  let p_anc = root.join("anc_case");
  let sib_anc = p_anc.join("parent/sibling.js");
  let anc = p_anc.join("parent/a");
  let nested_ctx = anc.join("b/ctx");
  let target = p_anc.join("sym_target");
  fs::create_dir_all(&nested_ctx).expect("create parent/a/b/ctx");
  fs::write(&sib_anc, "sibling").expect("write anc sibling");
  fs::write(nested_ctx.join("old.js"), "old").expect("write nested old.js");
  fs::create_dir_all(&target).expect("create sym_target");
  fs::write(target.join("sym.js"), "sym").expect("write sym.js");

  let (anc_analyzer, armed_anc, entered_anc, release_anc) =
    start_gated_watch(&anc, &[intern(&sib_anc)], &[intern(&nested_ctx)], future).await;
  armed_anc.store(true, Ordering::SeqCst);
  fs::rename(&anc, p_anc.join("a.old")).expect("move ancestor away");
  fs::create_dir_all(anc.join("b")).expect("recreate ancestor/b");
  symlink(&target, &nested_ctx).expect("replace nested_ctx with symlink");
  anc_analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(anc.as_std_path().to_path_buf()),
  );
  timeout(Duration::from_secs(5), entered_anc.notified())
    .await
    .expect("ancestor parent stat reaches gate");
  anc_analyzer
    .watch_update(
      (vec![], vec![intern(&sib_anc)]),
      Default::default(),
      Default::default(),
    )
    .await;
  release_anc.notify_one();
  wait_until(
    || {
      anc_analyzer.is_idle()
        && anc_analyzer.dir_symlink_guard_state(&intern(&nested_ctx)) == Some((true, true))
        && is_present(
          &anc_analyzer.collect_time_info_entries().0,
          &nested_ctx.join("sym.js"),
        )
    },
    "surviving descendant refreshed after ancestor replacement",
  )
  .await;
}
