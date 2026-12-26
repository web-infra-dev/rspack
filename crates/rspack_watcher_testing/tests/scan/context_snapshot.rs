#[cfg(unix)]
use std::os::unix::fs::symlink;

use super::*;

fn fixture() -> (tempfile::TempDir, PathBuf) {
  let temp = tempfile::tempdir().expect("create fixture");
  let ctx = temp
    .path()
    .canonicalize()
    .expect("resolve fixture")
    .assert_utf8()
    .join("ctx");
  fs::create_dir(&ctx).expect("create context");
  (temp, ctx)
}

async fn scan_context(
  context: &Path,
  ignored: FsWatcherIgnored,
  follow_symlinks: bool,
) -> (TimeInfoEntries, TimeInfoEntries) {
  let harness = ScanHarness::new(ignored, follow_symlinks);
  let delta = harness
    .update(
      Default::default(),
      (vec![intern(context)], vec![]),
      Default::default(),
      SystemTime::now(),
    )
    .await
    .expect("register context");
  harness
    .scan_directory_tree(delta.dirs_to_scan, true, None)
    .await;
  harness.collect_time_info_entries()
}

fn file_safe_time(entries: &TimeInfoEntries, path: &Path) -> u64 {
  let Some(TimeInfoEntry::Entry { safe_time, .. }) = find_entry(entries, path) else {
    panic!("expected a file entry for {path}: {entries:?}");
  };
  *safe_time
}

#[tokio::test]
async fn collect_time_info_entries_includes_what_a_context_scan_found() {
  let (_temp, ctx) = fixture();
  let sub = ctx.join("sub");
  let top = ctx.join("top");
  let deep = sub.join("deep");
  let dep = ctx.join("node_modules").join("dep");
  let now = SystemTime::now();
  for file in [&top, &deep, &dep] {
    write_with_mtime(file, "member", now);
  }
  let ignored = FsWatcherIgnored::Paths(vec!["**/node_modules/**".to_string()]);
  let (files, directories) = scan_context(&ctx, ignored, false).await;
  file_safe_time(&files, &top);
  let deep_time = file_safe_time(&files, &deep);
  assert_eq!(
    find_entry(&files, &sub),
    Some(&TimeInfoEntry::ExistenceOnlyTimeEntry)
  );
  assert!(matches!(
    find_entry(&directories, &sub),
    Some(TimeInfoEntry::OnlySafeTimeEntry { .. })
  ));
  assert_eq!(
    find_entry(&files, &dep),
    None,
    "ignored paths are not scanned"
  );
  assert!(
    matches!(find_entry(&directories, &ctx), Some(TimeInfoEntry::OnlySafeTimeEntry { safe_time }) if *safe_time >= deep_time),
    "context safeTime covers the files below it: {directories:?}"
  );
}

#[cfg(unix)]
fn link_outside(ctx: &Path, names: &[&str]) {
  let outside = ctx.parent().expect("fixture root").join("outside");
  write_with_mtime(&outside.join("deep"), "member", SystemTime::now());
  for name in names {
    symlink(&outside, ctx.join(name)).expect("link directory");
  }
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn collect_time_info_entries_follows_symlinked_directories_in_a_context() {
  let (_temp, ctx) = fixture();
  link_outside(&ctx, &["linked"]);
  symlink(&ctx, ctx.join("loop")).expect("link back to context");

  let (files, directories) = scan_context(&ctx, Default::default(), true).await;
  file_safe_time(&files, &ctx.join("linked/deep"));
  assert!(matches!(
    find_entry(&directories, &ctx.join("linked")),
    Some(TimeInfoEntry::OnlySafeTimeEntry { .. })
  ));
  assert_eq!(find_entry(&directories, &ctx.join("loop")), None);
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn collect_time_info_entries_reports_every_alias_of_a_symlinked_directory() {
  let (_temp, ctx) = fixture();
  link_outside(&ctx, &["a", "b"]);

  let (files, _) = scan_context(&ctx, Default::default(), true).await;
  for name in ["a/deep", "b/deep"] {
    file_safe_time(&files, &ctx.join(name));
  }
}

#[cfg(unix)]
#[tokio::test]
async fn collect_time_info_entries_records_links_it_does_not_follow_as_entries() {
  let (_temp, ctx) = fixture();
  write_with_mtime(&ctx.join("dir/inside"), "member", SystemTime::now());
  symlink(ctx.join("gone"), ctx.join("dangling")).expect("dangling link");
  symlink(ctx.join("dir"), ctx.join("sibling")).expect("sibling link");
  symlink(&ctx, ctx.join("loop")).expect("link back to context");

  let (files, _) = scan_context(&ctx, Default::default(), true).await;
  for name in ["dangling", "sibling", "loop"] {
    file_safe_time(&files, &ctx.join(name));
  }
  assert_eq!(
    find_entry(&files, &ctx.join("sibling/inside")),
    None,
    "a link into its own directory is not descended"
  );
}

#[cfg(unix)]
#[tokio::test]
async fn ignored_directory_target_keeps_only_the_link_on_scan_and_rewatch() {
  let (_temp, ctx) = fixture();
  link_outside(&ctx, &["linked"]);
  let target = ctx.parent().expect("fixture root").join("outside");
  let link = ctx.join("linked");
  let keep = ctx.join("keep.js");
  write_with_mtime(&keep, "keep", SystemTime::now());

  for ignored in [
    FsWatcherIgnored::Path(target.to_string()),
    FsWatcherIgnored::Function(Arc::new(move |path| {
      let ignored = Path::new(&path) == target;
      Box::pin(async move { ignored })
    })),
  ] {
    let harness = ScanHarness::new(ignored, true);
    for initial in [true, false] {
      let files = if initial { vec![intern(&keep)] } else { vec![] };
      let delta = harness
        .update(
          (files, vec![]),
          (vec![intern(&ctx)], vec![]),
          Default::default(),
          SystemTime::now(),
        )
        .await
        .expect("watch context");
      harness
        .scan_directory_tree(delta.dirs_to_scan, initial, None)
        .await;
      let (files, directories) = harness.collect_time_info_entries();
      file_safe_time(&files, &link);
      assert_eq!(find_entry(&directories, &link), None);
      assert_eq!(find_entry(&files, &link.join("deep")), None);

      harness
        .update(
          Default::default(),
          (vec![], vec![intern(&ctx)]),
          Default::default(),
          SystemTime::now(),
        )
        .await
        .expect("keep only the file subscription");
    }
  }
}

#[cfg(unix)]
async fn pin_file_in_context(ctx: &Path) -> ScanHarness {
  let keep = ctx.join("keep.js");
  write_with_mtime(&keep, "keep", SystemTime::now());
  let harness = ScanHarness::new(FsWatcherIgnored::None, true);
  let delta = harness
    .update(
      (vec![intern(keep)], vec![]),
      (vec![intern(ctx)], vec![]),
      Default::default(),
      SystemTime::now(),
    )
    .await
    .expect("watch context and file");
  harness
    .scan_directory_tree(delta.dirs_to_scan, true, None)
    .await;
  harness
    .update(
      Default::default(),
      (vec![], vec![intern(ctx)]),
      Default::default(),
      SystemTime::now(),
    )
    .await
    .expect("keep only the file watch");
  harness
}

#[cfg(unix)]
#[tokio::test]
async fn rewatch_preserves_known_directory_symlinks_without_reporting_changes() {
  let (_temp, ctx) = fixture();
  link_outside(&ctx, &["linked"]);
  let link = intern(ctx.join("linked"));
  let plain = ctx.join("plain");
  fs::create_dir(&plain).expect("create ordinary directory");
  for scan_while_pinned in [false, true] {
    let harness = pin_file_in_context(&ctx).await;
    if scan_while_pinned {
      harness.scan_directory(&intern(&ctx), false).await;
      let (files, _) = harness.collect_time_info_entries();
      file_safe_time(&files, link.as_path());
      assert_eq!(files.iter().filter(|(p, _)| p == link.as_str()).count(), 1);
    }
    let delta = harness
      .update(
        Default::default(),
        (vec![intern(&ctx)], vec![]),
        Default::default(),
        SystemTime::now(),
      )
      .await
      .expect("rewatch context");
    assert!(delta.dirs_to_scan.contains(&intern(&plain)));
    assert!(!delta.dirs_to_scan.contains(&link));
    let (events, _) = harness.scan_directory(&intern(&ctx), false).await;
    assert!(events.is_empty(), "unchanged directory link: {events:?}");
    assert!(harness.directory_state(&link).is_none());
  }
}

#[cfg(unix)]
#[tokio::test]
async fn rewatch_reports_a_retargeted_link_and_descends_into_a_real_replacement() {
  let (_temp, ctx) = fixture();
  link_outside(&ctx, &["retargeted", "replaced"]);
  let retargeted = ctx.join("retargeted");
  let replaced = ctx.join("replaced");
  let harness = pin_file_in_context(&ctx).await;
  let other = ctx.parent().expect("fixture root").join("other");
  fs::create_dir(&other).expect("create new target");
  fs::remove_file(&retargeted).expect("remove old link");
  symlink(&other, &retargeted).expect("retarget link");
  fs::remove_file(&replaced).expect("remove second link");
  fs::create_dir(&replaced).expect("replace link with directory");
  write_with_mtime(
    &replaced.join("file"),
    "new",
    SystemTime::UNIX_EPOCH + Duration::from_secs(60),
  );

  harness
    .update(
      Default::default(),
      (vec![intern(&ctx)], vec![]),
      Default::default(),
      SystemTime::now(),
    )
    .await
    .expect("rewatch context");
  let (events, children) = harness.scan_directory(&intern(&ctx), false).await;
  assert!(events.contains(&(intern(&retargeted), FsEventKind::Change)));
  assert!(events.contains(&(intern(&replaced), FsEventKind::Change)));
  assert_eq!(children, [intern(&replaced)]);
  let events = harness.scan_directory_tree(children, true, None).await;
  assert!(events.contains(&(intern(replaced.join("file")), FsEventKind::Change)));
}

#[cfg(unix)]
#[tokio::test]
async fn file_only_scans_preserve_retained_symlink_hop_timestamp() {
  let (_temp, ctx) = fixture();
  link_outside(&ctx, &["linked"]);
  let link = ctx.join("linked");
  let harness = ScanHarness::new(FsWatcherIgnored::None, true);
  let delta = harness
    .update(
      (vec![intern(link.join("deep"))], vec![]),
      (vec![intern(&ctx)], vec![]),
      Default::default(),
      SystemTime::now(),
    )
    .await
    .expect("watch context and file through link");
  harness
    .scan_directory_tree(delta.dirs_to_scan, true, None)
    .await;
  harness
    .update(
      Default::default(),
      (vec![], vec![intern(&ctx)]),
      Default::default(),
      SystemTime::now(),
    )
    .await
    .expect("keep only the file through the link");

  harness.scan_directory(&intern(&ctx), false).await;
  let (files, _) = harness.collect_time_info_entries();
  file_safe_time(&files, &link);
  let (events, _) = harness.scan_directory(&intern(&ctx), false).await;
  assert!(events.is_empty(), "unchanged symlink hop: {events:?}");
}

#[cfg(unix)]
#[tokio::test]
async fn queued_child_scan_skips_a_replacement_symlink_before_parent_rescan() {
  let (_temp, ctx) = fixture();
  let target = ctx.parent().expect("fixture root").join("outside");
  let child = ctx.join("child");
  let deep = child.join("deep.js");
  let keep = ctx.join("keep.js");
  write_with_mtime(&keep, "keep", SystemTime::now());
  write_with_mtime(&target.join("deep.js"), "outside", SystemTime::now());

  for parent_first in [false, true] {
    for ignored in [
      FsWatcherIgnored::Path(target.to_string()),
      FsWatcherIgnored::Function(Arc::new({
        let target = target.clone();
        move |path| {
          let ignored = Path::new(&path) == target;
          Box::pin(async move { ignored })
        }
      })),
    ] {
      fs::create_dir(&child).expect("create child");
      let harness = ScanHarness::new(ignored, true);
      let delta = harness
        .update(
          (vec![intern(&keep)], vec![]),
          (vec![intern(&ctx)], vec![]),
          Default::default(),
          SystemTime::now(),
        )
        .await
        .expect("watch context and file");
      harness
        .scan_directory_tree(delta.dirs_to_scan, true, None)
        .await;
      harness
        .update(
          Default::default(),
          (vec![], vec![intern(&ctx)]),
          Default::default(),
          SystemTime::now(),
        )
        .await
        .expect("keep only the file watch");
      let delta = harness
        .update(
          Default::default(),
          (vec![intern(&ctx)], vec![]),
          Default::default(),
          SystemTime::now(),
        )
        .await
        .expect("rewatch context");
      assert!(delta.dirs_to_scan.contains(&intern(&ctx)));
      assert!(delta.dirs_to_scan.contains(&intern(&child)));

      fs::remove_dir(&child).expect("remove child");
      symlink(&target, &child).expect("replace queued child");
      let order = if parent_first {
        [&ctx, &child]
      } else {
        [&child, &ctx]
      };
      for dir in order {
        let (events, _) = harness.scan_directory(&intern(dir), dir == &child).await;
        assert!(
          !events.iter().any(|(path, _)| path == &intern(&deep)),
          "{events:?}"
        );
        let (files, _) = harness.collect_time_info_entries();
        assert_eq!(find_entry(&files, &deep), None);
      }
      let (files, dirs) = harness.collect_time_info_entries();
      file_safe_time(&files, &child);
      assert_eq!(find_entry(&dirs, &child), None);
      harness
        .update(
          (vec![], vec![intern(&keep)]),
          (vec![], vec![intern(&ctx)]),
          Default::default(),
          SystemTime::now(),
        )
        .await
        .expect("unwatch");
      assert_eq!(harness.watcher_counts(), (0, (0, 0)));
      fs::remove_file(&child).expect("remove link");
    }
  }
}

#[cfg(unix)]
#[tokio::test]
async fn queued_child_rescan_preserves_the_snapshot_until_parent_reclassifies_it() {
  let (_temp, ctx) = fixture();
  let child = ctx.join("child");
  let old = child.join("old.js");
  let target = ctx.parent().expect("fixture root").join("outside");
  write_with_mtime(&old, "old", SystemTime::now());
  write_with_mtime(&target.join("new.js"), "outside", SystemTime::now());
  let harness = ScanHarness::new(FsWatcherIgnored::Path(target.to_string()), true);
  let delta = harness
    .update(
      Default::default(),
      (vec![intern(&ctx)], vec![]),
      Default::default(),
      SystemTime::now(),
    )
    .await
    .expect("watch context");
  harness
    .scan_directory_tree(delta.dirs_to_scan, true, None)
    .await;
  let (files, _) = harness.collect_time_info_entries();
  let before = file_safe_time(&files, &old);

  fs::remove_file(&old).expect("remove old file");
  fs::remove_dir(&child).expect("remove child");
  symlink(&target, &child).expect("replace child");
  let (events, _) = harness.scan_directory(&intern(&child), false).await;
  assert!(events.is_empty(), "{events:?}");
  let (files, _) = harness.collect_time_info_entries();
  assert_eq!(file_safe_time(&files, &old), before);
  assert_eq!(find_entry(&files, &child.join("new.js")), None);

  harness.scan_directory(&intern(&ctx), false).await;
  let (files, _) = harness.collect_time_info_entries();
  assert_eq!(find_entry(&files, &old), None);
  file_safe_time(&files, &child);
}

#[cfg(unix)]
#[tokio::test]
async fn rewatch_skips_cached_directory_replaced_by_an_ignored_symlink() {
  let (_temp, ctx) = fixture();
  let target = ctx.parent().expect("fixture root").join("outside");
  let child = ctx.join("child");
  let plain = ctx.join("plain");
  let keep = ctx.join("keep.js");
  fs::create_dir(&plain).expect("create unchanged directory");
  write_with_mtime(&keep, "keep", SystemTime::now());
  write_with_mtime(&target.join("deep.js"), "outside", SystemTime::now());

  for ignored in [
    FsWatcherIgnored::Path(target.to_string()),
    FsWatcherIgnored::Function(Arc::new({
      let target = target.clone();
      move |path| {
        let ignored = Path::new(&path) == target;
        Box::pin(async move { ignored })
      }
    })),
  ] {
    fs::create_dir(&child).expect("create original directory");
    let harness = ScanHarness::new(ignored, true);
    let delta = harness
      .update(
        (vec![intern(&keep)], vec![]),
        (vec![intern(&ctx)], vec![]),
        Default::default(),
        SystemTime::now(),
      )
      .await
      .expect("watch context and file");
    harness
      .scan_directory_tree(delta.dirs_to_scan, true, None)
      .await;
    assert!(harness.directory_state(&intern(&child)).is_some());
    harness
      .update(
        Default::default(),
        (vec![], vec![intern(&ctx)]),
        Default::default(),
        SystemTime::now(),
      )
      .await
      .expect("keep only the file watch");

    fs::remove_dir(&child).expect("remove directory");
    symlink(&target, &child).expect("replace directory with symlink");
    let delta = harness
      .update(
        Default::default(),
        (vec![intern(&ctx)], vec![]),
        Default::default(),
        SystemTime::now(),
      )
      .await
      .expect("rewatch context");

    assert!(delta.dirs_to_scan.contains(&intern(&plain)));
    assert!(delta.dirs_to_scan.contains(&intern(&ctx)));
    assert!(!delta.dirs_to_scan.contains(&intern(&child)));
    assert!(harness.directory_state(&intern(&child)).is_none());
    let events = harness
      .scan_directory_tree(delta.dirs_to_scan, false, None)
      .await;
    let (files, dirs) = harness.collect_time_info_entries();
    let deep = child.join("deep.js");
    file_safe_time(&files, &child);
    assert!(
      !events
        .iter()
        .any(|(path, _)| path.as_str() == deep.as_str())
    );
    assert_eq!(find_entry(&files, &deep), None);
    assert_eq!(find_entry(&dirs, &child), None);
    fs::remove_file(&child).expect("remove symlink");
  }
}

#[cfg(unix)]
#[tokio::test]
async fn queued_scan_drops_explicit_results_after_child_demotion() {
  let (_temp, ctx) = fixture();
  let child = ctx.join("child");
  let outside = ctx.parent().expect("fixture root").join("outside");
  let deep = child.join("deep");
  fs::create_dir(&child).expect("create child");
  let harness = ScanHarness::new(FsWatcherIgnored::Path(outside.to_string()), true);
  let delta = harness
    .update(
      Default::default(),
      (vec![intern(&ctx), intern(&child)], vec![]),
      Default::default(),
      SystemTime::now(),
    )
    .await
    .expect("watch both contexts");
  assert!(delta.dirs_to_scan.contains(&intern(&child)));
  harness.scan_directory(&intern(&ctx), true).await;
  let initial = harness.directory_state(&intern(&child)).expect("child");
  assert!(initial.scanning && initial.has_explicit_directory_sub);
  assert_eq!(initial.parent_context, Some(intern(&ctx)));

  harness
    .update(
      Default::default(),
      (vec![], vec![intern(&child)]),
      Default::default(),
      SystemTime::now(),
    )
    .await
    .expect("keep only parent");
  fs::remove_dir(&child).expect("remove child");
  link_outside(&ctx, &["child"]);

  // Run the original queued request before the parent can reclassify the link.
  let events = harness
    .scan_directory_tree(vec![intern(&child)], true, None)
    .await;
  assert!(
    !events.iter().any(|(path, _)| path == &intern(&deep)),
    "{events:?}"
  );
  let (files, _) = harness.collect_time_info_entries();
  assert_eq!(find_entry(&files, &deep), None);
  let state = harness
    .directory_state(&intern(&child))
    .expect("nested child");
  assert!(!state.scanning && !state.has_explicit_directory_sub);
  assert_ne!(state.scan_id, initial.scan_id);
  harness.scan_directory(&intern(&ctx), false).await;
  assert!(harness.directory_state(&intern(&child)).is_none());
}

#[tokio::test]
async fn queued_scan_restarts_after_child_promotion_with_or_without_demotion() {
  let (_temp, ctx) = fixture();
  let child = ctx.join("child");
  let deep = child.join("deep");
  fs::create_dir(&child).expect("create child");
  for demote in [false, true] {
    let harness = ScanHarness::new(FsWatcherIgnored::None, true);
    let update = |add, remove| {
      harness.update(
        Default::default(),
        (add, remove),
        Default::default(),
        SystemTime::now(),
      )
    };
    update(vec![intern(&ctx)], vec![])
      .await
      .expect("watch parent");
    let (_, children) = harness.scan_directory(&intern(&ctx), true).await;
    assert_eq!(children, [intern(&child)]);
    let initial = harness
      .directory_state(&intern(&child))
      .expect("nested child");
    assert!(initial.scanning && !initial.has_explicit_directory_sub);
    update(vec![intern(&child)], vec![])
      .await
      .expect("promote child");
    if demote {
      update(vec![], vec![intern(&child)])
        .await
        .expect("demote child");
    }
    write_with_mtime(&deep, "new file", SystemTime::now());
    let events = harness.scan_directory_tree(children, true, None).await;
    let state = harness.directory_state(&intern(&child)).expect("child");
    assert_ne!(state.scan_id, initial.scan_id);
    assert!(!state.scanning && !state.scan_again);
    assert_eq!(state.has_explicit_directory_sub, !demote);
    assert_eq!(state.parent_context, Some(intern(&ctx)));
    assert!(
      events.contains(&(intern(&deep), FsEventKind::Change)),
      "{events:?}"
    );
    file_safe_time(&harness.collect_time_info_entries().0, &deep);
    fs::remove_file(&deep).expect("remove file");
  }
}
