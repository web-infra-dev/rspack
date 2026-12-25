#![cfg(unix)]

mod alias;
mod helpers;

use std::{
  fs,
  os::unix::fs::symlink,
  sync::{Arc, atomic::Ordering},
  time::{Duration, SystemTime},
};

use helpers::{
  dir_safe_time_of, file_safe_time_of, has_dep, intern, is_present, snapshot_entry,
  start_gated_watch, wait_until, watch_and_scan,
};
use notify::{
  Event, EventKind,
  event::{CreateKind, RemoveKind},
};
use rspack_paths::AssertUtf8;
use rspack_watcher::{
  FsEventKind, FsWatcherIgnored, TimeInfoEntry,
  testing::{DirectoryAnalyzer, setup_test_fs_accuracy},
};
use tokio::time::{sleep, timeout};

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

#[tokio::test]
async fn coalesced_recheck_preserves_skip_dir_sweep_across_create() {
  setup_test_fs_accuracy();
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let future = SystemTime::now() + Duration::from_secs(60);

  for (idx, remove_first) in [true, false].into_iter().enumerate() {
    let base = root.join(format!("c308_{idx}"));
    let parent = base.join("parent");
    let sib = parent.join("sibling.js");
    let ctx = parent.join("ctx");
    let staged = base.join("staged");
    let new_js = ctx.join("new.js");
    fs::create_dir_all(&ctx).expect("create ctx");
    fs::create_dir(&staged).expect("create staged");
    fs::write(&sib, "sibling").expect("write sibling");
    fs::write(ctx.join("old.js"), "old").expect("write old.js");
    fs::write(staged.join("new.js"), "new").expect("write new.js");

    let (mut analyzer, armed, entered, release) =
      start_gated_watch(&ctx, &[intern(&sib)], &[intern(&ctx)], future).await;
    armed.store(true, Ordering::SeqCst);
    fs::rename(&ctx, base.join("old")).expect("move ctx away");
    fs::rename(&staged, &ctx).expect("move staged into ctx");

    let rm_ev =
      Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(ctx.as_std_path().to_path_buf());
    let mk_ev =
      Event::new(EventKind::Create(CreateKind::Folder)).add_path(ctx.as_std_path().to_path_buf());
    analyzer.deliver_native_event_immediately(rm_ev.clone());
    timeout(Duration::from_secs(5), entered.notified())
      .await
      .expect("parent stat reaches gate");

    if remove_first {
      analyzer.deliver_native_event_immediately(rm_ev);
      analyzer.deliver_native_event_immediately(mk_ev);
    } else {
      analyzer.deliver_native_event_immediately(mk_ev);
      analyzer.deliver_native_event_immediately(rm_ev);
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
      let flags = analyzer.entry_stat_recheck_flags(&intern(&parent), &intern(&ctx));
      let idle = analyzer.is_scanning_idle();
      let entries = analyzer.collect_time_info_entries().0;
      let has_new = is_present(&entries, &new_js);
      let has_old = is_present(&entries, &ctx.join("old.js"));
      if flags == Some((true, true, true, true)) && idle && has_new && !has_old {
        break;
      }
      assert!(
        tokio::time::Instant::now() < deadline,
        "timed out waiting for coalesced flags: flags={flags:?} idle={idle} has_new={has_new} has_old={has_old}"
      );
      sleep(Duration::from_millis(10)).await;
    }
    let watch_before_release = analyzer.dir_watch_id(&intern(&ctx));
    let _ = analyzer.drain_events();

    release.notify_one();
    wait_until(|| analyzer.is_idle(), "coalesced recheck finishes").await;
    assert!(
      analyzer.drain_events().is_empty(),
      "coalesced recheck must not re-sweep ctx (remove_first={remove_first})"
    );
    assert_eq!(analyzer.dir_watch_id(&intern(&ctx)), watch_before_release);
  }
}
