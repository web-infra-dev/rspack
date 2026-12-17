#![cfg(target_os = "macos")]

use std::{fs, os::unix::fs::symlink, time::SystemTime};

use rspack_paths::{AssertUtf8, InternedPath};
use rspack_watcher::testing::{ScanHarness, WatchOrderRecorder};

#[tokio::test]
async fn linked_package_trees_use_their_nearest_common_directory() {
  let temp = tempfile::tempdir().expect("create fixture");
  let root = temp
    .path()
    .canonicalize()
    .expect("resolve fixture")
    .assert_utf8();
  let ctx = root.join("ctx");
  let packages = root.join("packages");
  fs::create_dir(&ctx).expect("create context");
  for name in ["pkg", "pkg-extra"] {
    let target = packages.join(name);
    fs::create_dir_all(target.join("src/nested")).expect("create package tree");
    symlink(target, ctx.join(name)).expect("link package");
  }
  let harness = ScanHarness::new(Default::default(), true);
  let ctx = InternedPath::from(ctx);
  let delta = harness
    .update(
      Default::default(),
      (vec![ctx.clone()], vec![]),
      Default::default(),
      SystemTime::now(),
    )
    .await
    .expect("subscribe");
  let recorder = WatchOrderRecorder::default();
  harness
    .scan_directory_tree(delta.dirs_to_scan, true, Some(&recorder))
    .await;
  assert_eq!(recorder.watched_dirs(), [ctx, InternedPath::from(packages)]);
}
