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
  age, dir_safe_time_of, file_safe_time_of, future, has_dep, intern, is_present, mk_any, mk_dir,
  rm_dir, rm_file, snapshot_entry, start_gated_watch, temp_root, wait_gate, wait_until,
  watch_and_scan, write_file,
};
use rspack_watcher::{FsEventKind, FsWatcherIgnored, TimeInfoEntry, testing::DirectoryAnalyzer};
use tokio::time::sleep;

#[tokio::test]
async fn sync_parent_guard_tracks_dir_symlink_and_file_replacements() {
  let (_tmp, root) = temp_root();
  let (parent, ctx, target) = (
    root.join("parent"),
    root.join("parent/ctx"),
    root.join("target"),
  );
  write_file(&ctx.join("a.js"), "real");
  write_file(&target.join("a.js"), "sym");
  age(&ctx.join("a.js"));
  age(&target.join("a.js"));

  let mut analyzer = DirectoryAnalyzer::with_follow_symlinks(false);
  watch_and_scan(&mut analyzer, &[], &[intern(&ctx)], future()).await;
  assert_eq!(
    analyzer.dir_symlink_guard_state(&intern(&ctx)),
    Some((false, false))
  );
  assert_eq!(analyzer.dir_symlink_guard_state(&intern(&parent)), None);
  let w0 = analyzer.dir_watch_id(&intern(&ctx));

  // real dir -> symlink dir: updates is_symlink_dir, attaches ParentGuard, renews watch.
  fs::rename(&ctx, root.join("ctx.old")).expect("move ctx away");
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
  analyzer.on_native_event(rm_file(&ctx));
  wait_until(
    || {
      analyzer.is_idle()
        && snapshot_entry(&analyzer.collect_time_info_entries().1, &ctx)
          == Some(TimeInfoEntry::Null)
    },
    "symlink dir -> regular file transition",
  )
  .await;
  assert!(has_dep(
    &analyzer.drain_events(),
    &intern(&ctx),
    FsEventKind::Remove
  ));
  assert!(matches!(
    analyzer.dir_symlink_guard_state(&intern(&ctx)),
    Some((_, true))
  ));

  // regular file -> real dir via Entry Create: recovers DirNode synchronously and releases ParentGuard.
  fs::remove_file(&ctx).expect("remove regular file ctx");
  fs::create_dir(&ctx).expect("recreate real dir ctx");
  analyzer.on_native_event(mk_any(&ctx));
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
  write_file(&file, "real-aged");
  age(&file);
  let mut file_analyzer = DirectoryAnalyzer::with_follow_symlinks(false);
  watch_and_scan(&mut file_analyzer, &[intern(&file)], &[], future()).await;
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
  assert!(has_dep(
    &file_analyzer.drain_events(),
    &intern(&file),
    FsEventKind::Change
  ));
}

#[tokio::test]
async fn empty_symlink_dir_replaced_with_empty_real_dir_syncs_in_one_event() {
  let (_tmp, root) = temp_root();
  let (parent, ctx, old, staged) = (
    root.join("parent"),
    root.join("parent/ctx"),
    root.join("old"),
    root.join("staged"),
  );
  fs::create_dir_all(&parent).expect("create parent");
  fs::create_dir(&old).expect("create old");
  fs::create_dir(&staged).expect("create staged");
  age(&old);
  age(&staged);
  symlink(&old, &ctx).expect("create symlink ctx");

  // Parent-guarded dir transition must decide synchronously even while async ignored stalls.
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
  analyzer.on_native_event(rm_file(&ctx));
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
  let (_tmp, root) = temp_root();
  let (ctx, old, staged) = (
    root.join("parent/ctx"),
    root.join("old"),
    root.join("staged"),
  );
  let (implicit_sub, explicit_sub) = (ctx.join("implicit_sub"), ctx.join("explicit_sub"));
  fs::create_dir_all(ctx.parent().expect("parent")).expect("create parent");
  for sub in ["implicit_sub", "explicit_sub"] {
    write_file(&old.join(sub).join("old.js"), "old");
    write_file(&staged.join(sub).join("new.js"), "new");
  }
  symlink(&old, &ctx).expect("create symlink ctx");

  let mut analyzer = DirectoryAnalyzer::with_follow_symlinks(false);
  watch_and_scan(
    &mut analyzer,
    &[],
    &[intern(&ctx), intern(&explicit_sub)],
    future(),
  )
  .await;
  let (w_ctx, w_imp, w_exp) = (
    analyzer.dir_watch_id(&intern(&ctx)),
    analyzer.dir_watch_id(&intern(&implicit_sub)),
    analyzer.dir_watch_id(&intern(&explicit_sub)),
  );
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
  let (_tmp, root) = temp_root();
  let (parent, ctx, old, staged, staged_two) = (
    root.join("parent"),
    root.join("parent/ctx"),
    root.join("old"),
    root.join("staged"),
    root.join("staged_two"),
  );
  fs::create_dir_all(&parent).expect("create parent");
  for dir in [&old, &staged, &staged_two] {
    fs::create_dir_all(dir.join("sub")).expect("create sub");
    age(dir);
  }
  symlink(&old, &ctx).expect("create symlink ctx");

  let mut analyzer = DirectoryAnalyzer::with_follow_symlinks(false);
  watch_and_scan(&mut analyzer, &[], &[intern(&ctx)], SystemTime::now()).await;
  let w0 = analyzer.dir_watch_id(&intern(&ctx));

  // Case A: Single PathRemoved carries both parent (ParentGuard) and self (ctx); runs once.
  fs::remove_file(&ctx).expect("unlink symlink ctx");
  fs::rename(&staged, &ctx).expect("move staged into ctx");
  analyzer.on_native_event(rm_file(&ctx));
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
  let deps: Vec<_> = batches.iter().flat_map(|b| &b.dependencies).collect();
  assert_eq!(
    deps
      .iter()
      .filter(|(p, k)| *p == intern(&ctx) && *k == FsEventKind::Remove)
      .count(),
    1,
    "must remove ctx once: {deps:?}"
  );
  assert_eq!(
    batches
      .iter()
      .flat_map(|b| &b.raw)
      .filter(|(p, _)| *p == intern(ctx.join("sub")))
      .count(),
    1,
    "must report subdir once: {deps:?}"
  );

  // Case B: Once parent is unwatched, Remove(Folder) has empty parent_dirs so self refreshes ctx.
  fs::remove_dir_all(&ctx).expect("remove real dir ctx");
  fs::rename(&staged_two, &ctx).expect("move staged_two into ctx");
  analyzer.on_native_event(rm_dir(&ctx));
  wait_until(
    || analyzer.dir_watch_id(&intern(&ctx)) != w1 && analyzer.is_idle(),
    "unparented self PathRemoved refreshes watch",
  )
  .await;
}

#[tokio::test]
async fn shared_symlink_target_remove_and_ignored_entry_filtering_preserved() {
  let (_tmp, root) = temp_root();
  let (external, pkg, app) = (
    root.join("external"),
    root.join("external/pkg"),
    root.join("app"),
  );
  let (link, other, staged_link) = (
    app.join("link"),
    app.join("other"),
    root.join("staged_link"),
  );
  write_file(&pkg.join("file.js"), "v1");
  write_file(&staged_link.join("new.js"), "new");
  fs::create_dir_all(&app).expect("create app");
  symlink(&pkg, &link).expect("create app/link");
  symlink(&pkg, &other).expect("create app/other");

  let mut shared = DirectoryAnalyzer::with_follow_symlinks(false);
  watch_and_scan(
    &mut shared,
    &[],
    &[intern(&external), intern(&link), intern(&other)],
    future(),
  )
  .await;

  fs::remove_file(&link).expect("unlink app/link");
  fs::rename(&staged_link, &link).expect("replace app/link with real dir");
  shared.on_native_event(rm_file(&link));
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
  shared.on_native_event(rm_dir(&pkg));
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

  // Unwatched entries under a watched parent keep async `ignored` filtering on Remove.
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
  watch_and_scan(&mut filtered, &[], &[intern(&external)], future()).await;
  fs::remove_dir(&ignored_dir).expect("remove ignored_dir");
  filtered.on_native_event(rm_dir(&ignored_dir));
  wait_until(|| filtered.is_idle(), "ignored entry remove stat finishes").await;
  assert!(filtered.drain_events().is_empty());
}

#[tokio::test]
async fn split_unwatch_and_fresh_rebind_do_not_miss_or_misreport() {
  let (_tmp, root) = temp_root();

  // 1. Repro 303 (split unwatch): keep ctx/sub while withdrawing sibling.js first, then ctx.
  let p303 = root.join("r303");
  let (sib303, ctx303, sub303, staged303) = (
    p303.join("parent/sibling.js"),
    p303.join("parent/ctx"),
    p303.join("parent/ctx/sub"),
    p303.join("staged"),
  );
  write_file(&sib303, "sibling");
  write_file(&sub303.join("old.js"), "old");
  write_file(&staged303.join("sub/new.js"), "new");

  let (a303, armed303, entered303, release303) = start_gated_watch(
    &ctx303,
    &[intern(&sib303)],
    &[intern(&ctx303), intern(&sub303)],
    future(),
  )
  .await;
  let w_sub0 = a303.dir_watch_id(&intern(&sub303));
  armed303.store(true, Ordering::SeqCst);
  fs::rename(&ctx303, p303.join("old")).expect("move 303 ctx away");
  fs::rename(&staged303, &ctx303).expect("move 303 staged into ctx");
  a303.on_native_event(rm_dir(&ctx303));
  wait_gate(&entered303, "303 parent stat reaches gate").await;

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

  // 2. Repro 304 & switch.rs: stale parent stat must not misreport newly subscribed ctx/sub/new.js.
  for (idx, (with_previous, keep_sibling)) in [(false, false), (true, false), (true, true)]
    .into_iter()
    .enumerate()
  {
    let base = root.join(format!("r304_{idx}"));
    let (sib, ctx, previous, new_file, staged) = (
      base.join("parent/sibling.js"),
      base.join("parent/ctx"),
      base.join("parent/ctx/previous.js"),
      base.join("parent/ctx/sub/new.js"),
      base.join("staged"),
    );
    write_file(&sib, "sibling");
    write_file(&ctx.join("sub/old.js"), "old");
    if with_previous {
      write_file(&previous, "previous");
    }
    write_file(&staged.join("sub/new.js"), "new");
    age(&staged.join("sub/new.js"));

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
    analyzer.on_native_event(rm_dir(&ctx));
    wait_gate(&entered, "stale parent stat reaches gate").await;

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
  let (sib_anc, anc, nested_ctx, target) = (
    p_anc.join("parent/sibling.js"),
    p_anc.join("parent/a"),
    p_anc.join("parent/a/b/ctx"),
    p_anc.join("sym_target"),
  );
  write_file(&sib_anc, "sibling");
  write_file(&nested_ctx.join("old.js"), "old");
  write_file(&target.join("sym.js"), "sym");

  let (anc_analyzer, armed_anc, entered_anc, release_anc) =
    start_gated_watch(&anc, &[intern(&sib_anc)], &[intern(&nested_ctx)], future()).await;
  armed_anc.store(true, Ordering::SeqCst);
  fs::rename(&anc, p_anc.join("a.old")).expect("move ancestor away");
  fs::create_dir_all(anc.join("b")).expect("recreate ancestor/b");
  symlink(&target, &nested_ctx).expect("replace nested_ctx with symlink");
  anc_analyzer.on_native_event(rm_dir(&anc));
  wait_gate(&entered_anc, "ancestor parent stat reaches gate").await;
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
  let (_tmp, root) = temp_root();

  for (idx, remove_first) in [true, false].into_iter().enumerate() {
    let base = root.join(format!("c308_{idx}"));
    let (parent, sib, ctx, staged) = (
      base.join("parent"),
      base.join("parent/sibling.js"),
      base.join("parent/ctx"),
      base.join("staged"),
    );
    write_file(&sib, "sibling");
    write_file(&ctx.join("old.js"), "old");
    write_file(&staged.join("new.js"), "new");

    let (mut analyzer, armed, entered, release) =
      start_gated_watch(&ctx, &[intern(&sib)], &[intern(&ctx)], future()).await;
    armed.store(true, Ordering::SeqCst);
    fs::rename(&ctx, base.join("old")).expect("move ctx away");
    fs::rename(&staged, &ctx).expect("move staged into ctx");

    analyzer.deliver_native_event_immediately(rm_dir(&ctx));
    wait_gate(&entered, "parent stat reaches gate").await;

    if remove_first {
      analyzer.deliver_native_event_immediately(rm_dir(&ctx));
      analyzer.deliver_native_event_immediately(mk_dir(&ctx));
    } else {
      analyzer.deliver_native_event_immediately(mk_dir(&ctx));
      analyzer.deliver_native_event_immediately(rm_dir(&ctx));
    }
    wait_until(
      || {
        let entries = analyzer.collect_time_info_entries().0;
        analyzer.entry_stat_recheck_flags(&intern(&parent), &intern(&ctx))
          == Some((true, true, true, true))
          && analyzer.is_scanning_idle()
          && is_present(&entries, &ctx.join("new.js"))
          && !is_present(&entries, &ctx.join("old.js"))
      },
      "coalesced flags and replaced scan to settle",
    )
    .await;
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
