#![cfg(unix)]

use std::{fs, os::unix::fs::symlink, time::Duration};

use notify::{EventKind, event::CreateKind};
use rspack_watcher::{FsEventKind, TimeInfoEntry, testing::DirectoryAnalyzer};
use tokio::time::sleep;

use super::helpers::{
  age, dir_safe_time_of, ev, future, has_dep, intern, is_present, mk_any, rm_dir, rm_file,
  snapshot_entry, temp_root, wait_until, watch_and_scan, write_file,
};

#[tokio::test]
async fn unlinking_symlink_dir_notifies_both_direct_and_aliased_parent_paths() {
  let (_tmp, root) = temp_root();
  let (parent, alias_parent, old) = (root.join("parent"), root.join("alias"), root.join("old"));
  let (ctx, alias_ctx) = (parent.join("ctx"), alias_parent.join("ctx"));

  fs::create_dir_all(&parent).expect("create parent");
  symlink(&parent, &alias_parent).expect("create alias -> parent");
  fs::create_dir(&old).expect("create old");
  symlink(&old, &ctx).expect("create parent/ctx -> old");

  let mut analyzer = DirectoryAnalyzer::with_follow_symlinks(false);
  watch_and_scan(
    &mut analyzer,
    &[],
    &[intern(&alias_ctx), intern(&ctx)],
    future(),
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
  analyzer.on_native_event(rm_file(&ctx));
  wait_until(
    || {
      let dirs = analyzer.collect_time_info_entries().1;
      analyzer.is_idle()
        && snapshot_entry(&dirs, &ctx) == Some(TimeInfoEntry::Null)
        && snapshot_entry(&dirs, &alias_ctx) == Some(TimeInfoEntry::Null)
    },
    "both direct and aliased symlink dirs marked Null after unlink",
  )
  .await;
  let batches = analyzer.drain_events();
  assert!(has_dep(&batches, &intern(&ctx), FsEventKind::Remove));
  assert!(has_dep(&batches, &intern(&alias_ctx), FsEventKind::Remove));

  // Writing under the former target must not emit delayed removals on either logical path.
  write_file(&old.join("former.js"), "old");
  analyzer.on_native_event(ev(
    EventKind::Create(CreateKind::File),
    &old.join("former.js"),
  ));
  sleep(Duration::from_millis(50)).await;
  assert!(analyzer.drain_events().is_empty());

  // Recreating the directory notifies and recovers both paths.
  fs::create_dir(&ctx).expect("recreate parent/ctx");
  analyzer.on_native_event(mk_any(&ctx));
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
  let (_tmp, root) = temp_root();

  // 1. Empty directory replacement with same aged mtime + direct missing dependency (313).
  let p_empty = root.join("empty_case");
  let (parent, alias_parent, staged) = (
    p_empty.join("parent"),
    p_empty.join("alias"),
    p_empty.join("staged"),
  );
  let (ctx, alias_ctx) = (parent.join("ctx"), alias_parent.join("ctx"));
  let alias_sibling = alias_parent.join("sibling.js");

  fs::create_dir_all(&parent).expect("create parent");
  symlink(&parent, &alias_parent).expect("create alias -> parent");
  write_file(&alias_sibling, "sibling");
  for dir in [&ctx, &staged] {
    fs::create_dir(dir).expect("create dir");
    age(dir);
  }

  let mut analyzer = DirectoryAnalyzer::with_follow_symlinks(false);
  analyzer
    .update(
      (vec![intern(&alias_sibling)], Vec::new()),
      (vec![intern(&alias_ctx)], Vec::new()),
      (vec![intern(ctx.join("missing.js"))], Vec::new()),
    )
    .await
    .expect("watch update");
  analyzer.scan(std::time::SystemTime::now());
  wait_until(|| analyzer.is_idle(), "initial scans to settle").await;
  let _ = analyzer.drain_events();
  let safe_before = dir_safe_time_of(&analyzer, &alias_ctx);

  fs::rename(&ctx, p_empty.join("old")).expect("move ctx away");
  fs::rename(&staged, &ctx).expect("move aged staged into ctx");
  analyzer.on_native_event(rm_dir(&ctx));
  wait_until(|| analyzer.is_idle(), "aliased empty replace finishes").await;
  let batches = analyzer.drain_events();
  assert!(has_dep(&batches, &intern(&alias_ctx), FsEventKind::Remove));
  assert!(has_dep(&batches, &intern(&alias_ctx), FsEventKind::Change));
  assert!(dir_safe_time_of(&analyzer, &alias_ctx) > safe_before);

  // 2. Non-empty replacement through alias reports new.js once without duplicate sweep churn.
  let p_full = root.join("full_case");
  let (parent_f, alias_parent_f, staged_f) = (
    p_full.join("parent"),
    p_full.join("alias"),
    p_full.join("staged"),
  );
  let (ctx_f, alias_ctx_f) = (parent_f.join("ctx"), alias_parent_f.join("ctx"));
  let alias_sib_f = alias_parent_f.join("sibling.js");
  fs::create_dir_all(&parent_f).expect("create parent_f");
  symlink(&parent_f, &alias_parent_f).expect("create alias_f");
  write_file(&alias_sib_f, "sibling");
  write_file(&ctx_f.join("old.js"), "old");
  write_file(&staged_f.join("new.js"), "new");

  let mut full_analyzer = DirectoryAnalyzer::with_follow_symlinks(false);
  watch_and_scan(
    &mut full_analyzer,
    &[intern(&alias_sib_f)],
    &[intern(&alias_ctx_f)],
    future(),
  )
  .await;

  fs::rename(&ctx_f, p_full.join("old")).expect("move ctx_f away");
  fs::rename(&staged_f, &ctx_f).expect("move staged_f into ctx_f");
  full_analyzer.on_native_event(rm_dir(&ctx_f));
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
  let new_js = intern(alias_ctx_f.join("new.js"));
  assert_eq!(
    full_analyzer
      .drain_events()
      .iter()
      .flat_map(|b| &b.raw)
      .filter(|(p, _)| *p == new_js)
      .count(),
    1,
    "must report aliased new.js once"
  );
}
