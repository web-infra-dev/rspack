use std::{
  fs,
  io::ErrorKind,
  path::{Path, PathBuf},
  time::{Duration, UNIX_EPOCH},
};

use notify::{
  Event, EventKind, RecursiveMode,
  event::{CreateKind, Flag, ModifyKind, RemoveKind, RenameMode},
};
use rspack_paths::{InternedPath, InternedPathSet};
use rspack_watcher::{
  FsEventKind,
  testing::{DirectoryAnalyzer, MockBackend, WatchOp},
};
use tempfile::TempDir;

type Delta = (Vec<InternedPath>, Vec<InternedPath>);

fn fixture() -> (TempDir, PathBuf, InternedPath) {
  let temp = TempDir::new().expect("create fixture");
  let base = temp.path().canonicalize().expect("resolve fixture");
  let base_ip = InternedPath::from(base.clone());
  (temp, base, base_ip)
}

fn empty() -> Delta {
  (vec![], vec![])
}

fn added(path: &InternedPath) -> Delta {
  (vec![path.clone()], vec![])
}

fn removed(path: &InternedPath) -> Delta {
  (vec![], vec![path.clone()])
}

fn ip(base: &Path, rel: &str) -> InternedPath {
  InternedPath::from(base.join(rel))
}

fn nr(path: InternedPath) -> (InternedPath, RecursiveMode) {
  (path, RecursiveMode::NonRecursive)
}

fn watch_nr(path: InternedPath) -> WatchOp {
  WatchOp::Watch(path, RecursiveMode::NonRecursive)
}

async fn apply(a: &DirectoryAnalyzer, files: Delta, contexts: Delta, missing: Delta) {
  a.update(files, contexts, missing).await.expect("update");
}

async fn add_file(a: &DirectoryAnalyzer, p: &InternedPath) {
  apply(a, added(p), empty(), empty()).await;
}

async fn rem_file(a: &DirectoryAnalyzer, p: &InternedPath) {
  apply(a, removed(p), empty(), empty()).await;
}

async fn add_ctx(a: &DirectoryAnalyzer, p: &InternedPath) {
  apply(a, empty(), added(p), empty()).await;
}

async fn add_miss(a: &DirectoryAnalyzer, p: &InternedPath) {
  apply(a, empty(), empty(), added(p)).await;
}

fn assert_nr(analyzer: &DirectoryAnalyzer, expected: &[InternedPath]) {
  let actual: InternedPathSet = analyzer
    .analyze()
    .into_iter()
    .map(|(p, m)| {
      assert_eq!(m, RecursiveMode::NonRecursive);
      p
    })
    .collect();
  let exp: InternedPathSet = expected.iter().cloned().collect();
  assert_eq!(actual, exp);
}

async fn swap_files(a: &DirectoryAnalyzer, add: &InternedPath, rem: &InternedPath) {
  apply(a, (vec![add.clone()], vec![rem.clone()]), empty(), empty()).await;
}

async fn next_events(analyzer: &mut DirectoryAnalyzer) -> Vec<(InternedPath, FsEventKind)> {
  tokio::time::timeout(Duration::from_secs(5), analyzer.next_events())
    .await
    .expect("the event processor should report the dependency change")
}

async fn expect_events(a: &mut DirectoryAnalyzer, expected: Vec<(InternedPath, FsEventKind)>) {
  assert_eq!(next_events(a).await, expected);
}

async fn emit_and_wait(a: &mut DirectoryAnalyzer, kind: EventKind, path: &InternedPath) {
  a.on_native_event(Event::new(kind).add_path(path.as_ref().to_path_buf()));
  next_events(a).await;
}

async fn scan_expect(a: &mut DirectoryAnalyzer, expected: Vec<(InternedPath, FsEventKind)>) {
  a.scan(UNIX_EPOCH);
  expect_events(a, expected).await;
}

async fn sync_assert_nr(a: &DirectoryAnalyzer, expected: &[InternedPath]) {
  apply(a, empty(), empty(), empty()).await;
  assert_nr(a, expected);
}

fn sync_ops(a: &DirectoryAnalyzer, mock: &MockBackend) -> Vec<WatchOp> {
  a.sync().expect("sync");
  mock.take_ops()
}

#[tokio::test]
async fn test_shared_pattern_survives_until_the_last_dependency_is_removed() {
  let (_temp, base, base_ip) = fixture();
  let (a, b) = (ip(&base, "a.js"), ip(&base, "b.js"));
  fs::write(&a, "a").expect("create a.js");
  fs::write(&b, "b").expect("create b.js");
  let d = DirectoryAnalyzer::default();
  let exp = [base_ip];
  apply(&d, (vec![a.clone(), b.clone()], vec![]), empty(), empty()).await;
  assert_nr(&d, &exp);
  rem_file(&d, &a).await;
  assert_nr(&d, &exp);
  sync_assert_nr(&d, &exp).await;
  rem_file(&d, &b).await;
  assert_nr(&d, &[]);
  sync_assert_nr(&d, &[]).await;
}

#[tokio::test]
async fn test_path_stays_watched_while_another_subscription_set_references_it() {
  let (_temp, base, base_ip) = fixture();
  let path = ip(&base, "a.js");
  let d = DirectoryAnalyzer::default();
  let exp = [base_ip];
  apply(&d, added(&path), empty(), added(&path)).await;
  assert_nr(&d, &exp);
  rem_file(&d, &path).await;
  assert_nr(&d, &exp);
  apply(&d, empty(), empty(), removed(&path)).await;
  assert_nr(&d, &[]);
}

#[tokio::test]
async fn test_invalidation_recomputes_the_existing_ancestor_and_watch_mode() {
  let (_temp, base, base_ip) = fixture();
  let parent = ip(&base, "new");
  let nested = ip(&base, "new/nested");
  let missing = ip(&base, "new/nested/a.js");
  let d = DirectoryAnalyzer::default();
  add_miss(&d, &missing).await;
  assert_nr(&d, std::slice::from_ref(&base_ip));
  fs::create_dir_all(&nested).expect("create nearer ancestor");
  d.invalidate_path(&parent);
  sync_assert_nr(&d, &[base_ip.clone(), parent.clone(), nested]).await;
  fs::remove_dir_all(&parent).expect("remove nearer ancestor");
  d.invalidate_path(&parent);
  sync_assert_nr(&d, &[base_ip]).await;
}

#[tokio::test]
async fn test_missing_to_files_migration_refreshes_the_pattern() {
  let (_temp, base, base_ip) = fixture();
  let (parent, path) = (ip(&base, "new"), ip(&base, "new/a.js"));
  let d = DirectoryAnalyzer::default();

  add_miss(&d, &path).await;
  assert_nr(&d, &[base_ip]);
  fs::create_dir(&parent).expect("create parent");
  fs::write(&path, "hello").expect("create dependency");
  apply(&d, added(&path), empty(), removed(&path)).await;
  assert_nr(&d, &[parent]);
}

#[tokio::test]
async fn test_missing_to_context_migration_refreshes_the_pattern() {
  let (_temp, base, base_ip) = fixture();
  let context = ip(&base, "ctx");
  let d = DirectoryAnalyzer::default();

  add_miss(&d, &context).await;
  assert_nr(&d, &[base_ip]);
  fs::create_dir(&context).expect("create context");
  apply(&d, empty(), added(&context), removed(&context)).await;
  assert_nr(&d, &[context]);
}

async fn expect_contains(a: &mut DirectoryAnalyzer, path: InternedPath, kind: FsEventKind) {
  assert!(next_events(a).await.contains(&(path, kind)));
}

#[tokio::test]
async fn test_inferred_context_removal_refreshes_the_pattern() {
  let (_temp, base, base_ip) = fixture();
  let (context, child) = (ip(&base, "ctx"), ip(&base, "ctx/a.js"));
  fs::create_dir(&context).expect("create context");
  fs::write(&child, "hello").expect("create child");
  let mut a = DirectoryAnalyzer::default();
  add_ctx(&a, &context).await;
  assert_nr(&a, std::slice::from_ref(&context));

  fs::remove_dir_all(&context).expect("remove context");
  a.on_native_event(
    Event::new(EventKind::Remove(RemoveKind::File)).add_path(child.as_ref().to_path_buf()),
  );
  expect_contains(&mut a, context, FsEventKind::Remove).await;
  sync_assert_nr(&a, &[base_ip]).await;
}

async fn assert_scan_appearance_refreshes_context(background_scan: bool) {
  let (_temp, base, base_ip) = fixture();
  let (context, child) = (ip(&base, "ctx"), ip(&base, "ctx/a.js"));
  let mut a = DirectoryAnalyzer::default();
  add_ctx(&a, &context).await;
  assert_nr(&a, &[base_ip]);
  fs::create_dir(&context).expect("create context after analysis");
  fs::write(&child, "hello").expect("create child");

  if background_scan {
    a.scan(UNIX_EPOCH);
  } else {
    a.on_scanned_change(&child);
  }
  expect_contains(&mut a, context.clone(), FsEventKind::Change).await;
  sync_assert_nr(&a, &[context]).await;
}

#[tokio::test]
async fn test_context_scan_refreshes_the_parent_context() {
  assert_scan_appearance_refreshes_context(false).await;
}

#[tokio::test]
async fn test_background_scan_refreshes_the_context() {
  assert_scan_appearance_refreshes_context(true).await;
}

#[tokio::test]
async fn test_scanner_remembers_a_removal_until_the_file_is_unregistered() {
  let (_temp, base, _) = fixture();
  let (gone, present) = (ip(&base, "gone.js"), ip(&base, "present.js"));
  fs::write(&present, "").expect("create present file");
  let mut a = DirectoryAnalyzer::default();
  add_file(&a, &gone).await;
  scan_expect(&mut a, vec![(gone.clone(), FsEventKind::Remove)]).await;

  let both = vec![gone.clone(), present.clone()];
  apply(&a, (both, vec![]), empty(), empty()).await;
  scan_expect(&mut a, vec![(present, FsEventKind::Change)]).await;

  rem_file(&a, &gone).await;
  add_file(&a, &gone).await;
  scan_expect(&mut a, vec![(gone, FsEventKind::Remove)]).await;
}

#[tokio::test]
async fn test_rescan_invalidates_before_empty_paths_and_unsupported_kind_returns() {
  for include_path in [false, true] {
    let (_temp, base, base_ip) = fixture();
    let context = ip(&base, "ctx");
    fs::create_dir(&context).expect("create context");
    let a = DirectoryAnalyzer::default();
    add_ctx(&a, &context).await;
    assert_nr(&a, std::slice::from_ref(&context));
    fs::remove_dir(&context).expect("remove context without a native removal event");

    let mut event = Event::new(EventKind::Other).set_flag(Flag::Rescan);
    if include_path {
      event = event.add_path(context.as_ref().to_path_buf());
    }
    a.on_native_event(event);
    sync_assert_nr(&a, &[base_ip]).await;
  }
}

#[cfg(unix)]
mod symlinks {
  use super::*;

  fn external_link() -> (TempDir, PathBuf, PathBuf) {
    let (temp, base, _) = fixture();
    let (project, target) = (base.join("project"), base.join("external"));
    fs::create_dir(&project).expect("create project");
    std::os::unix::fs::symlink(&target, project.join("link")).expect("create external symlink");
    (temp, project, target)
  }

  fn external_link_with_file() -> (TempDir, PathBuf, PathBuf) {
    let (temp, project, target) = external_link();
    fs::write(&target, "regular file").expect("create external file target");
    (temp, project, target)
  }

  fn create_dir_with_sub(dir: &Path, with_sub: bool) {
    fs::create_dir(dir).expect("create dir");
    if with_sub {
      fs::create_dir(dir.join("sub")).expect("create sub");
    }
  }

  fn replace_file_with_dir(target: &Path) {
    fs::remove_file(target).expect("remove file");
    fs::create_dir(target).expect("create dir");
  }

  #[tokio::test]
  async fn test_resolved_directory_symlink_retarget_refreshes_a_missing_dependency() {
    for has_sub in [true, false] {
      let (_temp, project, target) = external_link();
      create_dir_with_sub(&target, has_sub);
      let replacement = target.with_file_name("replacement");
      create_dir_with_sub(&replacement, !has_sub);
      let link = ip(&project, "link");
      let link_sub = ip(&project, "link/sub");
      let a = DirectoryAnalyzer::default();
      add_miss(&a, &ip(&project, "link/sub/a.js")).await;
      if has_sub {
        assert_nr(&a, std::slice::from_ref(&link_sub));
      } else {
        assert_nr(&a, std::slice::from_ref(&link));
      }
      fs::remove_file(project.join("link")).expect("remove link");
      std::os::unix::fs::symlink(&replacement, project.join("link")).expect("retarget link");
      if has_sub {
        sync_assert_nr(&a, &[link]).await;
      } else {
        sync_assert_nr(&a, &[link, link_sub]).await;
      }
    }
  }

  #[tokio::test]
  async fn test_resolved_directory_symlink_unlink_refreshes_a_missing_dependency() {
    for has_sub in [true, false] {
      let (_temp, project, target) = external_link();
      create_dir_with_sub(&target, has_sub);
      let a = DirectoryAnalyzer::default();
      add_miss(&a, &ip(&project, "link/sub/a.js")).await;
      let expected = ip(&project, if has_sub { "link/sub" } else { "link" });
      assert_nr(&a, &[expected]);
      fs::remove_file(project.join("link")).expect("unlink");
      sync_assert_nr(&a, &[InternedPath::from(project)]).await;
    }
  }

  #[tokio::test]
  async fn test_dangling_symlink_recovery_refreshes_an_unchanged_missing_dependency() {
    let (_temp, project, target) = external_link();
    let project_ip = InternedPath::from(project.clone());
    let missing = ip(&project, "link/a.js");
    let a = DirectoryAnalyzer::default();
    add_miss(&a, &missing).await;
    assert_nr(&a, std::slice::from_ref(&project_ip));
    fs::create_dir(&target).expect("create target");
    assert!(!missing.exists());
    sync_assert_nr(&a, &[project_ip, ip(&project, "link")]).await;
  }

  #[tokio::test]
  async fn test_file_target_becoming_a_directory_refreshes_a_descendant_dependency() {
    let (_temp, project, target) = external_link_with_file();
    let project_ip = InternedPath::from(project.clone());
    let a = DirectoryAnalyzer::default();
    add_miss(&a, &ip(&project, "link/a.js")).await;
    assert_nr(&a, std::slice::from_ref(&project_ip));
    replace_file_with_dir(&target);
    sync_assert_nr(&a, &[project_ip, ip(&project, "link")]).await;
  }

  #[tokio::test]
  async fn test_file_target_becoming_a_directory_refreshes_context_and_missing_roots() {
    for is_ctx in [false, true] {
      let (_temp, project, target) = external_link_with_file();
      let link = ip(&project, "link");
      let a = DirectoryAnalyzer::default();
      if is_ctx {
        add_ctx(&a, &link).await;
      } else {
        add_miss(&a, &link).await;
      }
      assert_nr(&a, &[InternedPath::from(project)]);
      replace_file_with_dir(&target);
      sync_assert_nr(&a, &[link]).await;
    }
  }
}

#[tokio::test]
async fn nested_contexts_route_unscanned_children_after_either_unsubscribes() {
  let (_temp, base, outer) = fixture();
  let inner = ip(&base, "inner");
  fs::create_dir(&inner).expect("create nested context");
  let ev =
    Event::new(EventKind::Remove(RemoveKind::File)).add_path(inner.join("unscanned/child.js"));

  for (unreg, rem) in [(&inner, &outer), (&outer, &inner)] {
    let mut a = DirectoryAnalyzer::default();
    add_ctx(&a, &outer).await;
    a.on_scanned_change(&inner);
    expect_events(&mut a, vec![(outer.clone(), FsEventKind::Change)]).await;
    apply(&a, empty(), added(&inner), added(&inner)).await;

    a.on_native_event(ev.clone());
    let ch = FsEventKind::Change;
    expect_events(&mut a, vec![(inner.clone(), ch), (outer.clone(), ch)]).await;
    apply(&a, empty(), removed(unreg), removed(&inner)).await;
    a.on_native_event(ev.clone());
    expect_events(&mut a, vec![(rem.clone(), ch)]).await;
  }
}

#[tokio::test]
async fn test_dynamic_ancestor_anchoring_advances_and_retreats_without_recursive_upgrade() {
  let (_temp, base_dir, base) = fixture();
  let (dir_a, dir_b) = (ip(&base_dir, "a"), ip(&base_dir, "a/b"));
  let deep = ip(&base_dir, "a/b/c/d.js");
  let (mut a, mock) = DirectoryAnalyzer::with_mock();

  add_miss(&a, &deep).await;
  assert_eq!(sync_ops(&a, &mock), vec![watch_nr(base.clone())]);
  assert_eq!(a.active_patterns(), vec![nr(base.clone())]);

  let rename_to = EventKind::Modify(ModifyKind::Name(RenameMode::To));
  let rm_dir = EventKind::Remove(RemoveKind::Folder);
  for (create, target, expected_active, expected_op, kind) in [
    (
      true,
      &dir_a,
      vec![base.clone(), dir_a.clone()],
      watch_nr(dir_a.clone()),
      EventKind::Create(CreateKind::Folder),
    ),
    (
      true,
      &dir_b,
      vec![base.clone(), dir_a.clone(), dir_b.clone()],
      watch_nr(dir_b.clone()),
      rename_to,
    ),
    (
      false,
      &dir_b,
      vec![base.clone(), dir_a.clone()],
      WatchOp::Unwatch(dir_b.clone()),
      rm_dir,
    ),
    (
      false,
      &dir_a,
      vec![base.clone()],
      WatchOp::Unwatch(dir_a.clone()),
      rm_dir,
    ),
  ] {
    if create {
      fs::create_dir(target).expect("mkdir");
    } else {
      fs::remove_dir(target).expect("rmdir");
    }
    emit_and_wait(&mut a, kind, target).await;
    let actual: InternedPathSet = a
      .active_patterns()
      .into_iter()
      .map(|(p, m)| {
        assert_eq!(m, RecursiveMode::NonRecursive);
        p
      })
      .collect();
    let expected: InternedPathSet = expected_active.into_iter().collect();
    assert_eq!(actual, expected);
    assert_eq!(mock.take_ops(), vec![expected_op]);
  }
}

#[tokio::test]
async fn test_context_subdirs_zero_teardown_under_unrelated_file_churn() {
  let (_temp, base_dir, base) = fixture();
  let (a, mock) = DirectoryAnalyzer::with_mock();
  let subdirs: Vec<_> = (0..1024)
    .map(|i| ip(&base_dir, &format!("sub_{i}")))
    .collect();
  let subdir_set: InternedPathSet = subdirs.iter().cloned().collect();

  let miss = ip(&base_dir, "absent/x/y/z.js");
  apply(&a, empty(), added(&base), added(&miss)).await;
  assert_eq!(sync_ops(&a, &mock).len(), 1);
  a.watch_context_subdirs(&subdirs)
    .expect("watch 1024 subdirs");
  assert_eq!(mock.take_ops().len(), 1024);

  for round in 0..5 {
    let file = ip(&base_dir, &format!("churn_{round}.js"));
    add_file(&a, &file).await;
    let _ = sync_ops(&a, &mock);
    rem_file(&a, &file).await;
    let _ = sync_ops(&a, &mock);
  }
  let ops = mock.take_ops();
  let leaked = ops.iter().any(|op| match op {
    WatchOp::Watch(p, _) | WatchOp::Unwatch(p) => subdir_set.contains(p),
  });
  assert!(
    !leaked,
    "retained context subdirs must have zero teardown: {ops:?}"
  );
}

#[tokio::test]
async fn test_install_before_unwatch_and_partial_failure_retains_active_watches() {
  let (_temp, base, _) = fixture();
  let (dir_a, dir_b, dir_c) = (ip(&base, "dir_a"), ip(&base, "dir_b"), ip(&base, "dir_c"));
  for d in [&dir_a, &dir_b, &dir_c] {
    fs::create_dir(d).expect("mkdir");
  }
  let (fa, fb, fc) = (ip(&dir_a, "a.js"), ip(&dir_b, "b.js"), ip(&dir_c, "c.js"));
  let (a, mock) = DirectoryAnalyzer::with_mock();

  add_file(&a, &fa).await;
  assert_eq!(sync_ops(&a, &mock), vec![watch_nr(dir_a.clone())]);

  swap_files(&a, &fb, &fa).await;
  assert_eq!(
    sync_ops(&a, &mock),
    vec![watch_nr(dir_b.clone()), WatchOp::Unwatch(dir_a)]
  );

  for err_kind in [
    ErrorKind::StorageFull,
    ErrorKind::OutOfMemory,
    ErrorKind::PermissionDenied,
  ] {
    mock.fail_watch(dir_c.clone(), err_kind, format!("simulated {err_kind:?}"));
    swap_files(&a, &fc, &fb).await;
    assert!(a.sync().is_err(), "expected failure for {err_kind:?}");
    assert_eq!(a.active_patterns(), vec![nr(dir_b.clone())]);
    assert!(
      mock.take_ops().is_empty(),
      "partial failure must retain existing watches"
    );

    mock.clear_fail(&dir_c);
    swap_files(&a, &fb, &fc).await;
    assert!(sync_ops(&a, &mock).is_empty());
  }
}

#[tokio::test]
async fn test_watch_and_unwatch_context_subdirs_share_active_watch_refcounts() {
  let (_temp, base, _) = fixture();
  let sub = ip(&base, "sub");
  fs::create_dir(&sub).expect("create sub");
  let file = ip(&sub, "a.js");
  let (a, mock) = DirectoryAnalyzer::with_mock();

  add_file(&a, &file).await;
  assert_eq!(sync_ops(&a, &mock), vec![watch_nr(sub.clone())]);
  a.watch_context_subdirs(std::slice::from_ref(&sub))
    .expect("watch subdir");
  assert!(mock.take_ops().is_empty());

  rem_file(&a, &file).await;
  assert!(sync_ops(&a, &mock).is_empty());
  assert_eq!(a.active_patterns(), vec![nr(sub.clone())]);

  add_file(&a, &file).await;
  assert!(sync_ops(&a, &mock).is_empty());
  a.unwatch_context_subdirs(std::slice::from_ref(&sub));
  assert!(mock.take_ops().is_empty());

  rem_file(&a, &file).await;
  assert_eq!(sync_ops(&a, &mock), vec![WatchOp::Unwatch(sub)]);
  assert!(a.active_patterns().is_empty());
}

#[tokio::test]
async fn test_unwatch_context_subdirs_prunes_descendants_and_allows_recreate() {
  let (_temp, base, _) = fixture();
  let (ctx, sub) = (ip(&base, "ctx"), ip(&base, "ctx/sub"));
  let (deep, sib) = (ip(&base, "ctx/sub/deep1"), ip(&base, "ctx/sub2"));
  for d in [&ctx, &sub, &deep, &sib] {
    fs::create_dir_all(d).expect("mkdir");
  }
  let (a, mock) = DirectoryAnalyzer::with_mock();
  a.watch_context_subdirs(&[ctx.clone(), sub.clone(), deep.clone(), sib.clone()])
    .expect("watch");
  assert_eq!(mock.take_ops().len(), 4);

  a.unwatch_context_subdirs(std::slice::from_ref(&sub));
  let ops = mock.take_ops();
  assert!(
    ops.len() == 2
      && ops.contains(&WatchOp::Unwatch(sub.clone()))
      && ops.contains(&WatchOp::Unwatch(deep.clone()))
  );
  let active = a.active_patterns();
  assert!(active.len() == 2 && active.contains(&nr(ctx)) && active.contains(&nr(sib)));

  a.watch_context_subdirs(&[sub.clone(), deep.clone()])
    .expect("rewatch");
  assert_eq!(mock.take_ops(), vec![watch_nr(sub), watch_nr(deep)]);
}

#[tokio::test]
async fn test_recursive_roots_lca_and_cross_set_migration() {
  let (_temp, base, base_ip) = fixture();
  let (sub, other) = (ip(&base, "pkg/sub"), ip(&base, "other/missing/a.js"));
  fs::create_dir_all(&sub).expect("create pkg/sub");
  let (a, mock) = DirectoryAnalyzer::with_recursive_mock();
  let watch_rec = |p| WatchOp::Watch(p, RecursiveMode::Recursive);

  add_miss(&a, &sub).await;
  assert_eq!(sync_ops(&a, &mock), vec![watch_rec(sub.clone())]);
  assert_eq!(
    a.active_patterns(),
    vec![(sub.clone(), RecursiveMode::Recursive)]
  );

  apply(&a, empty(), added(&sub), (vec![other], vec![sub.clone()])).await;
  let ops = sync_ops(&a, &mock);
  assert_eq!(
    a.active_patterns(),
    vec![(base_ip.clone(), RecursiveMode::Recursive)]
  );
  assert_eq!(ops, vec![watch_rec(base_ip), WatchOp::Unwatch(sub)]);
}
