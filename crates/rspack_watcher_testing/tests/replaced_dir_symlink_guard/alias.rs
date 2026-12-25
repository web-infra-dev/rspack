#![cfg(unix)]

use std::{
  fs,
  os::unix::fs::symlink,
  time::{Duration, SystemTime},
};

use notify::{
  Event, EventKind,
  event::{CreateKind, RemoveKind},
};
use rspack_paths::AssertUtf8;
use rspack_watcher::{
  FsEventKind, TimeInfoEntry,
  testing::{DirectoryAnalyzer, setup_test_fs_accuracy},
};
use tokio::time::sleep;

use super::helpers::{
  dir_safe_time_of, has_dep, intern, is_present, snapshot_entry, wait_until, watch_and_scan,
};

#[tokio::test]
async fn unlinking_symlink_dir_notifies_both_direct_and_aliased_parent_paths() {
  setup_test_fs_accuracy();

  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let parent = root.join("parent");
  let alias_parent = root.join("alias");
  let old = root.join("old");
  let ctx = parent.join("ctx");
  let alias_ctx = alias_parent.join("ctx");

  fs::create_dir_all(&parent).expect("create parent");
  symlink(&parent, &alias_parent).expect("create alias -> parent");
  fs::create_dir(&old).expect("create old");
  symlink(&old, &ctx).expect("create parent/ctx -> old");

  let mut analyzer = DirectoryAnalyzer::with_follow_symlinks(false);
  watch_and_scan(
    &mut analyzer,
    &[],
    &[intern(&alias_ctx), intern(&ctx)],
    SystemTime::now() + Duration::from_secs(60),
  )
  .await;

  assert_eq!(
    analyzer.dir_symlink_guard_state(&intern(&ctx)),
    Some((true, true))
  );
  assert_eq!(
    analyzer.dir_symlink_guard_state(&intern(&alias_ctx)),
    Some((true, true))
  );

  // Unlink parent/ctx while keeping old intact; deliver the native-path event only.
  fs::remove_file(&ctx).expect("unlink parent/ctx");
  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::File)).add_path(ctx.as_std_path().to_path_buf()),
  );
  wait_until(
    || {
      analyzer.is_idle()
        && snapshot_entry(&analyzer.collect_time_info_entries().1, &ctx)
          == Some(TimeInfoEntry::Null)
        && snapshot_entry(&analyzer.collect_time_info_entries().1, &alias_ctx)
          == Some(TimeInfoEntry::Null)
    },
    "both direct and aliased symlink dirs marked Null after unlink",
  )
  .await;
  let unlink_batches = analyzer.drain_events();
  assert!(has_dep(&unlink_batches, &intern(&ctx), FsEventKind::Remove));
  assert!(has_dep(
    &unlink_batches,
    &intern(&alias_ctx),
    FsEventKind::Remove
  ));

  // Writing under the former target must not emit delayed removals on either logical path.
  fs::write(old.join("former.js"), "old").expect("write old/former.js");
  analyzer.on_native_event(
    Event::new(EventKind::Create(CreateKind::File))
      .add_path(old.join("former.js").as_std_path().to_path_buf()),
  );
  sleep(Duration::from_millis(50)).await;
  assert!(analyzer.drain_events().is_empty());

  // Recreating the directory notifies and recovers both paths.
  fs::create_dir(&ctx).expect("recreate parent/ctx");
  analyzer.on_native_event(
    Event::new(EventKind::Create(CreateKind::Any)).add_path(ctx.as_std_path().to_path_buf()),
  );
  wait_until(
    || {
      analyzer.is_idle()
        && analyzer.dir_symlink_guard_state(&intern(&ctx)) == Some((false, false))
        && analyzer.dir_symlink_guard_state(&intern(&alias_ctx)) == Some((false, false))
    },
    "both direct and aliased dirs recover after recreation",
  )
  .await;
}

#[tokio::test]
async fn aliased_empty_and_nonempty_dir_replace_with_direct_missing_dep() {
  setup_test_fs_accuracy();

  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let aged = SystemTime::UNIX_EPOCH + Duration::from_secs(123);

  // 1. Empty directory replacement with same aged mtime + direct missing dependency (313).
  let p_empty = root.join("empty_case");
  let parent = p_empty.join("parent");
  let alias_parent = p_empty.join("alias");
  let ctx = parent.join("ctx");
  let alias_ctx = alias_parent.join("ctx");
  let alias_sibling = alias_parent.join("sibling.js");
  let direct_missing = ctx.join("missing.js");
  let staged = p_empty.join("staged");

  fs::create_dir_all(&parent).expect("create parent");
  symlink(&parent, &alias_parent).expect("create alias -> parent");
  fs::write(&alias_sibling, "sibling").expect("write sibling");
  for dir in [&ctx, &staged] {
    fs::create_dir(dir).expect("create dir");
    fs::File::open(dir)
      .expect("open dir")
      .set_modified(aged)
      .expect("age dir");
  }

  let mut analyzer = DirectoryAnalyzer::with_follow_symlinks(false);
  analyzer
    .update(
      (vec![intern(&alias_sibling)], Vec::new()),
      (vec![intern(&alias_ctx)], Vec::new()),
      (vec![intern(&direct_missing)], Vec::new()),
    )
    .await
    .expect("watch update");
  analyzer.scan(SystemTime::now());
  wait_until(|| analyzer.is_idle(), "initial scans to settle").await;
  let _ = analyzer.drain_events();
  let safe_before = dir_safe_time_of(&analyzer, &alias_ctx);

  fs::rename(&ctx, p_empty.join("old")).expect("move ctx away");
  fs::rename(&staged, &ctx).expect("move aged staged into ctx");
  analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(ctx.as_std_path().to_path_buf()),
  );
  wait_until(|| analyzer.is_idle(), "aliased empty replace finishes").await;
  let batches = analyzer.drain_events();
  assert!(has_dep(&batches, &intern(&alias_ctx), FsEventKind::Remove));
  assert!(has_dep(&batches, &intern(&alias_ctx), FsEventKind::Change));
  assert!(dir_safe_time_of(&analyzer, &alias_ctx) > safe_before);

  // 2. Non-empty replacement through alias reports new.js once without duplicate sweep churn.
  let p_full = root.join("full_case");
  let parent_f = p_full.join("parent");
  let alias_parent_f = p_full.join("alias");
  let ctx_f = parent_f.join("ctx");
  let alias_ctx_f = alias_parent_f.join("ctx");
  let alias_sib_f = alias_parent_f.join("sibling.js");
  let staged_f = p_full.join("staged");
  fs::create_dir_all(&parent_f).expect("create parent_f");
  symlink(&parent_f, &alias_parent_f).expect("create alias_f");
  fs::create_dir(&ctx_f).expect("create ctx_f");
  fs::create_dir(&staged_f).expect("create staged_f");
  fs::write(&alias_sib_f, "sibling").expect("write sibling_f");
  fs::write(ctx_f.join("old.js"), "old").expect("write old.js");
  fs::write(staged_f.join("new.js"), "new").expect("write new.js");

  let mut full_analyzer = DirectoryAnalyzer::with_follow_symlinks(false);
  watch_and_scan(
    &mut full_analyzer,
    &[intern(&alias_sib_f)],
    &[intern(&alias_ctx_f)],
    SystemTime::now() + Duration::from_secs(60),
  )
  .await;

  fs::rename(&ctx_f, p_full.join("old")).expect("move ctx_f away");
  fs::rename(&staged_f, &ctx_f).expect("move staged_f into ctx_f");
  full_analyzer.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(ctx_f.as_std_path().to_path_buf()),
  );
  wait_until(
    || {
      full_analyzer.is_idle()
        && is_present(
          &full_analyzer.collect_time_info_entries().0,
          &alias_ctx_f.join("new.js"),
        )
    },
    "aliased non-empty replace discovers new.js",
  )
  .await;
  let full_batches = full_analyzer.drain_events();
  let new_js = intern(alias_ctx_f.join("new.js"));
  let raw_new_count = full_batches
    .iter()
    .flat_map(|b| &b.raw)
    .filter(|(p, _)| *p == new_js)
    .count();
  assert_eq!(raw_new_count, 1, "must report aliased new.js once");
}
