#![cfg(unix)]

use std::{
  fs,
  os::unix::fs::symlink,
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath};
use rspack_watcher::{
  FsEventKind, FsWatcherIgnored,
  testing::{DirectoryAnalyzer, ScanHarness},
};

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn shared_hop_routes_only_to_remaining_subscriptions() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  fs::create_dir(root.join("real")).expect("create directory");
  fs::write(root.join("real/file"), "data").expect("write file");
  symlink("real", root.join("hop")).expect("shared hop");
  symlink("hop", root.join("alias")).expect("alias");
  symlink("real", root.join("hop-extra")).expect("independent hop");

  let path = |name: &str| InternedPath::from(root.join(name));
  let file = path("alias/file");
  let dir = path("alias/");
  let missing = path("alias/missing");
  let mut analyzer = DirectoryAnalyzer::with_follow_symlinks(true);
  analyzer
    .update(
      (vec![file.clone(), path("hop-extra/file")], vec![]),
      (vec![dir.clone()], vec![]),
      (vec![missing.clone()], vec![]),
    )
    .await
    .expect("subscribe");
  analyzer
    .update((vec![], vec![file]), Default::default(), Default::default())
    .await
    .expect("unsubscribe file");

  for link in ["hop", "alias"] {
    analyzer.on_scanned_change(&path(link));
    let events = tokio::time::timeout(Duration::from_secs(2), analyzer.next_events())
      .await
      .expect("receive hop change");
    assert_eq!(events.len(), 2, "{events:?}");
    assert!(events.contains(&(dir.clone(), FsEventKind::Change)));
    assert!(events.contains(&(missing.clone(), FsEventKind::Change)));
  }
}

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn ignored_target_leaves_the_alias_as_a_hop_only() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp.path().canonicalize().expect("root").assert_utf8();
  let real = root.join("real");
  fs::create_dir(&real).expect("create directory");
  symlink("real", root.join("alias")).expect("alias");
  let alias = InternedPath::from(root.join("alias"));
  let harness = ScanHarness::new(FsWatcherIgnored::Path(real.to_string()), true);
  let add = || (vec![alias.clone()], vec![]);
  let delta = harness
    .update(add(), add(), add(), SystemTime::now())
    .await
    .expect("subscribe");
  assert_eq!(delta.dirs_to_scan, [InternedPath::from(root)]);
  assert!(harness.directory_state(&alias).is_none());
  assert!(harness.directory_state(&InternedPath::from(real)).is_none());
}
