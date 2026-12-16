#![cfg(unix)]

#[allow(dead_code)]
#[path = "../../rspack_watcher/tests/helpers/mod.rs"]
mod helpers;

use std::{
  fs,
  iter::empty,
  os::unix::fs::symlink,
  time::{Duration, SystemTime},
};

use helpers::TestHelper;
use rspack_paths::InternedPath;
use rspack_watcher::{FsWatcher, FsWatcherIgnored, FsWatcherOptions, TimeInfoEntry};

#[test]
fn edits_below_an_existing_directory_link_use_the_context_path() {
  let mut helper = TestHelper::new(|| {
    FsWatcher::new(
      FsWatcherOptions {
        follow_symlinks: true,
        aggregate_timeout: Some(50),
        ..Default::default()
      },
      FsWatcherIgnored::Paths(vec![
        "**/outside/nested".into(),
        "**/ctx/link/nested/ignored.js".into(),
      ]),
    )
  });
  let outside = helper.join("outside");
  let file = outside.join("nested/deep.js");
  let logical = "ctx/link/nested/deep.js";
  let ignored = helper.join("ctx/link/nested/ignored.js");
  fs::create_dir(helper.join("ctx")).expect("create context");
  fs::create_dir_all(outside.join("nested")).expect("create target");
  symlink(&outside, helper.join("ctx/link")).expect("link directory");
  let sibling = outside.join("config.js");
  fs::write(&sibling, "before").expect("create sibling");
  symlink(&sibling, helper.join("ctx/config.js")).expect("link file");
  fs::write(&ignored, "before").expect("create ignored file");
  fs::write(&file, "before").expect("create file");
  fs::File::open(&file)
    .expect("open file")
    .set_modified(SystemTime::now() - Duration::from_secs(60))
    .expect("age file");

  for first in [true, false] {
    let added = first.then(|| InternedPath::from("ctx"));
    let rx = helper.watch_since(
      (empty(), empty()),
      (added.into_iter(), empty()),
      (empty(), empty()),
      SystemTime::now() + Duration::from_secs(60),
    );
    let (initial, _) = helper.collect_time_info_entries();
    let TimeInfoEntry::Entry {
      timestamp: before, ..
    } = helper.time_info_entry(&initial, logical)
    else {
      panic!("missing initial timestamp for {logical}");
    };
    fs::write(&ignored, "skip").expect("edit ignored file");
    fs::write(&file, if first { "first" } else { "second" }).expect("edit file");
    helper.wait_for_change(
      &rx,
      logical,
      "ctx",
      |entry| matches!(entry, Some(TimeInfoEntry::Entry { timestamp, .. }) if timestamp != before),
    );
    let (files, dirs) = helper.collect_time_info_entries();
    assert!(
      !files
        .iter()
        .chain(&dirs)
        .any(|(p, _)| p.starts_with(outside.as_str()) || p == ignored.as_str())
    );

    fs::write(&sibling, "edit").expect("edit sibling");
    helper.wait_for_change(&rx, "ctx/config.js", "ctx", |_| true);
    helper.pause();
  }
}
