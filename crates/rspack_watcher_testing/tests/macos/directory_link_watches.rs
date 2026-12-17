#![cfg(target_os = "macos")]

#[allow(dead_code)]
#[path = "../../../rspack_watcher/tests/helpers/mod.rs"]
mod helpers;

use std::{
  env, fs,
  iter::{empty, once},
  os::unix::fs::symlink,
  process::Command,
  sync::mpsc::{Receiver, RecvTimeoutError},
  time::{Duration, SystemTime},
};

use helpers::{Event, TestHelper};
use rspack_paths::InternedPath;
use rspack_regex::RspackRegex;
use rspack_watcher::{FsWatcher, FsWatcherIgnored, FsWatcherOptions};

fn context(ignored: FsWatcherIgnored) -> TestHelper {
  TestHelper::new(|| {
    FsWatcher::new(
      FsWatcherOptions {
        follow_symlinks: true,
        aggregate_timeout: Some(50),
        ..Default::default()
      },
      ignored,
    )
  })
}

fn watch(helper: &mut TestHelper) -> Receiver<Event> {
  helper.watch_since(
    (empty(), empty()),
    (once(InternedPath::from("ctx")), empty()),
    (empty(), empty()),
    SystemTime::now() + Duration::from_secs(60),
  )
}

#[test]
fn recursive_link_watch_skips_ignored_subtrees() {
  let mut helper = context(FsWatcherIgnored::Regex(
    RspackRegex::new("/dist$").expect("regex"),
  ));
  fs::create_dir(helper.join("ctx")).expect("create context");
  fs::create_dir_all(helper.join("outside/nested/dist")).expect("create output");
  symlink(helper.join("outside"), helper.join("ctx/link")).expect("link directory");
  helper.file("outside/nested/entry.js");
  helper.file("outside/nested/dist/bundle.js");
  let rx = watch(&mut helper);
  let (files, dirs) = helper.wait_for_files(&["ctx/link/nested/entry.js"]);
  let output = helper.join("ctx/link/nested/dist");
  assert!(
    !files
      .iter()
      .chain(&dirs)
      .any(|(p, _)| p.starts_with(output.as_str()))
  );
  helper.file("outside/nested/entry.js");
  helper.wait_for_change(&rx, "ctx/link/nested/entry.js", "ctx", |_| true);
  while rx.recv_timeout(Duration::from_millis(200)).is_ok() {}
  helper.file("outside/nested/dist/bundle.js");
  assert!(matches!(
    rx.recv_timeout(Duration::from_secs(1)),
    Err(RecvTimeoutError::Timeout)
  ));
  helper.file("outside/nested/entry.js");
  helper.wait_for_change(&rx, "ctx/link/nested/entry.js", "ctx", |_| true);
}

#[test]
fn directory_links_leave_room_for_file_links() {
  // notify shares its FSEvents root limit across every watcher in the process.
  if env::var_os("RSPACK_TEST_LIMITED_FSEVENTS").is_none() {
    let status = Command::new("/bin/sh")
      .args([
        "-c",
        r#"ulimit -n 256 && exec "$1" --exact directory_links_leave_room_for_file_links"#,
        "watch-test",
      ])
      .arg(env::current_exe().expect("test binary"))
      .env("RSPACK_TEST_LIMITED_FSEVENTS", "1")
      .status()
      .expect("run with 21 FSEvents roots");
    assert!(status.success());
    return;
  }
  let mut helper = context(FsWatcherIgnored::None);
  fs::create_dir_all(helper.join("ctx/sub")).expect("create context");
  fs::create_dir(helper.join("config")).expect("create config");
  helper.file("config/options.js");
  symlink(
    helper.join("config/options.js"),
    helper.join("ctx/sub/options.js"),
  )
  .expect("link config");
  for i in 0..20 {
    let target = helper.join(&format!("pkg{i}"));
    fs::create_dir(&target).expect("create package");
    symlink(target, helper.join(&format!("ctx/pkg{i}"))).expect("link package");
  }
  let rx = watch(&mut helper);
  helper.wait_for_files(&["ctx/sub/options.js"]);
  helper.file("config/options.js");
  helper.wait_for_change(&rx, "ctx/sub/options.js", "ctx", |_| true);
}
