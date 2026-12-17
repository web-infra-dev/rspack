#![cfg(target_os = "macos")]

#[allow(dead_code)]
#[path = "../../../rspack_watcher/tests/helpers/mod.rs"]
mod helpers;

use std::{
  env, fs,
  iter::empty,
  os::unix::fs::symlink,
  process::Command,
  sync::mpsc::{Receiver, RecvTimeoutError},
  time::{Duration, SystemTime},
};

use helpers::{Event, TestHelper};
use rspack_paths::InternedPath;
use rspack_watcher::{FsWatcher, FsWatcherOptions};

fn fixture() -> TestHelper {
  let helper = TestHelper::new(|| {
    FsWatcher::new(
      FsWatcherOptions {
        follow_symlinks: true,
        aggregate_timeout: Some(40),
        ..Default::default()
      },
      Default::default(),
    )
  });
  fs::create_dir(helper.join("ctx")).expect("create context");
  fs::create_dir(helper.join("packages")).expect("create packages");
  helper
}

fn watch(helper: &mut TestHelper, first: bool) -> Receiver<Event> {
  let added = first.then(|| InternedPath::from("ctx"));
  helper.watch_since(
    (empty(), empty()),
    (added.into_iter(), empty()),
    (empty(), empty()),
    SystemTime::now() + Duration::from_secs(60),
  )
}

fn link(helper: &TestHelper, name: &str) {
  let target = helper.join(&format!("packages/{name}"));
  fs::create_dir(&target).expect("create package");
  fs::write(target.join("old.js"), "before").expect("create file");
  symlink(target, helper.join(&format!("ctx/{name}"))).expect("link package");
}

#[test]
fn linked_packages_share_a_root() {
  if env::var_os("RSPACK_TEST_LINK_ROOTS").is_none() {
    let status = Command::new("/bin/sh")
      .args([
        "-c",
        r#"ulimit -n 256 && exec "$1" --exact linked_packages_share_a_root"#,
        "watch-test",
      ])
      .arg(env::current_exe().expect("test binary"))
      .env("RSPACK_TEST_LINK_ROOTS", "1")
      .status()
      .expect("run with 21 FSEvents roots");
    assert!(status.success());
    return;
  }
  let mut h = fixture();
  for i in 0..24 {
    link(&h, &format!("pkg{i}"));
  }
  let rx = watch(&mut h, true);
  for i in 0..24 {
    h.file(&format!("packages/pkg{i}/old.js"));
    h.wait_for_change(&rx, &format!("ctx/pkg{i}/old.js"), "ctx", |_| true);
  }
  while rx.recv_timeout(Duration::from_millis(200)).is_ok() {}
  h.file("packages/unrelated.js");
  assert!(matches!(
    rx.recv_timeout(Duration::from_secs(1)),
    Err(RecvTimeoutError::Timeout)
  ));
}

#[test]
fn replacing_a_link_with_a_directory_stops_reporting_its_old_target() {
  let mut h = fixture();
  link(&h, "pkg");
  let rx = watch(&mut h, true);
  h.wait_for_files(&["ctx/pkg/old.js"]);
  let pkg = h.join("ctx/pkg");
  fs::remove_file(&pkg).expect("remove link");
  h.wait_for_change(&rx, "ctx/pkg", "ctx", |_| true);
  fs::create_dir(&pkg).expect("replace link");
  h.wait_for_change(&rx, "ctx/pkg", "ctx", |_| true);
  h.file("ctx/pkg/live.js");
  h.wait_for_change(&rx, "ctx/pkg/live.js", "ctx", |_| true);
  h.pause();
  let rx = watch(&mut h, false);
  while rx.recv_timeout(Duration::from_millis(200)).is_ok() {}
  h.file("packages/pkg/old.js");
  assert!(matches!(
    rx.recv_timeout(Duration::from_secs(1)),
    Err(RecvTimeoutError::Timeout)
  ));
  h.file("ctx/pkg/live.js");
  h.wait_for_change(&rx, "ctx/pkg/live.js", "ctx", |_| true);
}
