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
#[ignore = "Aligned with watchpack: SymlinkScope single-owner policy avoids O(2^k) DAG projection"]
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
  let deep = ctx.join("linked/deep");
  let old = SystemTime::now() - Duration::from_secs(60);
  for path in [link.as_path(), &deep] {
    fs::File::open(path)
      .expect("open link target")
      .set_modified(old)
      .expect("age link target before watching");
  }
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
    assert!(delta.dirs_to_scan.contains(&link));
    let (events, _) = harness.scan_directory(&intern(&ctx), false).await;
    assert!(events.is_empty(), "unchanged directory link: {events:?}");
    let (events, _) = harness.scan_directory(&link, true).await;
    assert!(events.is_empty(), "unchanged link target: {events:?}");
    let (files, _) = harness.collect_time_info_entries();
    file_safe_time(&files, &deep);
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
  let mtime = SystemTime::UNIX_EPOCH + Duration::from_secs(60);
  write_with_mtime(&other.join("new-file"), "new target", mtime);
  fs::remove_file(&retargeted).expect("remove old link");
  symlink(&other, &retargeted).expect("retarget link");
  fs::remove_file(&replaced).expect("remove second link");
  fs::create_dir(&replaced).expect("replace link with directory");
  write_with_mtime(&replaced.join("file"), "new", mtime);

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
  assert_eq!(children.len(), 2);
  assert!(children.contains(&intern(&replaced)));
  assert!(children.contains(&intern(&retargeted)));
  let events = harness.scan_directory_tree(children, true, None).await;
  assert!(events.contains(&(intern(replaced.join("file")), FsEventKind::Change)));
  assert!(events.contains(&(intern(retargeted.join("new-file")), FsEventKind::Change)));
  let (files, _) = harness.collect_time_info_entries();
  file_safe_time(&files, &retargeted.join("new-file"));
  assert_eq!(find_entry(&files, &retargeted.join("deep")), None);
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
async fn late_context_scan_preserves_waiting_link_timestamp_after_unwatch() {
  let (_temp, ctx) = fixture();
  link_outside(&ctx, &["a", "b"]);
  let keep = ctx.join("keep.js");
  write_with_mtime(&keep, "keep", SystemTime::now());
  let marker = ctx.join("pause");
  let (ignored, entered, gate) = pause_once_on(marker.clone());
  let harness = ScanHarness::new(ignored, true);
  let context = intern(&ctx);
  let delta = harness
    .update(
      (vec![intern(&keep)], vec![]),
      (vec![context.clone()], vec![]),
      Default::default(),
      SystemTime::now(),
    )
    .await
    .expect("watch context and file");
  harness
    .scan_directory_tree(delta.dirs_to_scan, true, None)
    .await;
  let (files, dirs) = harness.collect_time_info_entries();
  let a = ctx.join("a");
  let b = ctx.join("b");
  let (owner, waiter) = if find_entry(&dirs, &a).is_some() {
    (&a, &b)
  } else {
    (&b, &a)
  };
  let Some(TimeInfoEntry::Entry { timestamp, .. }) = find_entry(&files, waiter) else {
    panic!("missing waiting link timestamp: {files:?}");
  };

  write_with_mtime(&marker, "", SystemTime::now());
  let unwatch = async {
    tokio::time::timeout(Duration::from_secs(5), entered.wait())
      .await
      .expect("rescan reached marker");
    harness
      .update(
        Default::default(),
        (vec![], vec![context.clone()]),
        Default::default(),
        SystemTime::now(),
      )
      .await
      .expect("retain only the file watch");
    gate.release();
  };
  tokio::join!(harness.scan_directory(&context, false), unwatch);

  let (files, _) = harness.collect_time_info_entries();
  assert!(
    matches!(
      find_entry(&files, waiter),
      Some(TimeInfoEntry::Entry { timestamp: after, .. }) if after == timestamp
    ),
    "{files:?}"
  );
  assert_eq!(
    find_entry(&files, owner),
    Some(&TimeInfoEntry::ExistenceOnlyTimeEntry)
  );
}

#[tokio::test]
async fn replayed_child_attach_does_not_leave_a_subscription_after_unwatch() {
  let (_temp, ctx) = fixture();
  let child = ctx.join("child");
  fs::create_dir(&child).expect("create child");
  for follow_symlinks in [false, true] {
    let harness = ScanHarness::new(FsWatcherIgnored::None, follow_symlinks);
    for _ in 0..2 {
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
      let state = harness
        .directory_state(&intern(&child))
        .expect("attached child");
      assert_eq!(state.parent_context, Some(intern(&ctx)));
      harness.replay_plain_child_attach(&intern(&child));
      harness
        .update(
          Default::default(),
          (vec![], vec![intern(&ctx)]),
          Default::default(),
          SystemTime::now(),
        )
        .await
        .expect("unwatch context");
      assert_eq!(harness.watcher_counts(), (0, (0, 0)));
    }
  }
}

#[cfg(unix)]
#[tokio::test]
async fn stale_plain_child_attach_cannot_override_a_directory_symlink() {
  let (_temp, ctx) = fixture();
  let child = ctx.join("child");
  fs::create_dir(&child).expect("create child");
  link_outside(&ctx, &["owner"]);
  let harness = ScanHarness::new(FsWatcherIgnored::None, true);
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

  fs::remove_dir(&child).expect("remove child");
  link_outside(&ctx, &["child"]);
  harness.scan_directory(&intern(&ctx), false).await;
  assert!(harness.directory_state(&intern(&child)).is_none());
  harness.replay_plain_child_attach(&intern(&child));
  assert!(harness.directory_state(&intern(&child)).is_none());

  fs::remove_file(&child).expect("remove link");
  fs::create_dir(&child).expect("restore directory");
  let (_, children) = harness.scan_directory(&intern(&ctx), false).await;
  assert_eq!(children, [intern(&child)]);
}
