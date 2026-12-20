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
#[ignore = "Aligned with watchpack: SymlinkScope only follows the owner link; projecting every alias explodes exponentially (O(2^k)) on multi-level symlink DAGs."]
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
async fn collect_time_info_entries_follows_only_owner_alias_for_multi_level_symlinks() {
  let (_temp, ctx) = fixture();
  let outside = ctx.parent().expect("fixture root").join("outside");
  let deep = outside.join("deep");
  write_with_mtime(&deep, "member", SystemTime::now());
  fs::create_dir(ctx.join("sub")).expect("create sub");
  let link_a = ctx.join("a");
  let link_b = ctx.join("sub/b");
  symlink(&outside, &link_a).expect("link a");
  symlink(&outside, &link_b).expect("link sub/b");

  let (files, directories) = scan_context(&ctx, Default::default(), true).await;
  let a_deep = find_entry(&files, &link_a.join("deep")).is_some();
  let b_deep = find_entry(&files, &link_b.join("deep")).is_some();
  assert!(
    a_deep ^ b_deep,
    "exactly one symlink owner must expose deep: files={files:?}"
  );
  let owner_link = if a_deep { &link_a } else { &link_b };
  assert!(matches!(
    find_entry(&directories, owner_link),
    Some(TimeInfoEntry::OnlySafeTimeEntry { .. })
  ));
  assert_eq!(
    find_entry(&files, &deep),
    None,
    "unwatched real target path must not leak outside symlink owner projection: files={files:?}"
  );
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
