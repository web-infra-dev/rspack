#![cfg(any(target_os = "macos", windows))]

#[allow(dead_code)]
#[path = "../../rspack_watcher/tests/helpers/mod.rs"]
mod helpers;

#[cfg(target_os = "macos")]
use std::os::unix::fs::{symlink as symlink_dir, symlink as symlink_file};
#[cfg(windows)]
use std::os::windows::fs::{symlink_dir, symlink_file};
use std::{
  fs,
  iter::{empty, once},
  sync::mpsc::Receiver,
  time::{Duration, Instant, SystemTime},
};

use helpers::{ChangedEvent, Event, TestHelper};
use rspack_paths::InternedPath;
use rspack_watcher::{FsWatcher, FsWatcherOptions};

fn fixture() -> TestHelper {
  let h = TestHelper::new(|| {
    FsWatcher::new(
      FsWatcherOptions {
        follow_symlinks: true,
        aggregate_timeout: Some(40),
        ..Default::default()
      },
      Default::default(),
    )
  });
  for dir in ["ctx/files", "ctx/dirs", "outside/nested"] {
    fs::create_dir_all(h.join(dir)).expect("create fixture");
  }
  h.file("outside/options.js");
  h.file("outside/nested/deep.js");
  symlink_dir(h.join("outside"), h.join("ctx/dirs/pkg")).expect("link directory");
  symlink_file(h.join("outside/options.js"), h.join("ctx/files/config.js")).expect("link file");
  h
}

fn watch(h: &mut TestHelper) -> Receiver<Event> {
  h.watch_since(
    (empty(), empty()),
    (
      ["ctx/files", "ctx/dirs"]
        .map(InternedPath::from)
        .into_iter(),
      empty(),
    ),
    (empty(), empty()),
    SystemTime::now() + Duration::from_secs(60),
  )
}

#[cfg(target_os = "macos")]
#[test]
fn each_instance_needs_one_recursive_root() {
  use std::{env, process::Command};

  use notify::{RecursiveMode, Watcher};

  // 256 descriptors allow 21 FSEvents roots in this process.
  if env::var_os("RSPACK_TEST_SINGLE_ROOT").is_none() {
    let status = Command::new("/bin/sh")
      .args([
        "-c",
        r#"ulimit -n 256 && exec "$1" --exact each_instance_needs_one_recursive_root"#,
        "watch-test",
      ])
      .arg(env::current_exe().expect("test binary"))
      .env("RSPACK_TEST_SINGLE_ROOT", "1")
      .status()
      .expect("limit FSEvents roots");
    assert!(status.success());
    return;
  }
  let mut h = fixture();
  let mut reserved = notify::recommended_watcher(|_| {}).expect("create reservation watcher");
  for i in 0..20 {
    let dir = h.join(&format!("reserved-{i}"));
    fs::create_dir(&dir).expect("create independent directory");
    reserved
      .watch(dir.as_std_path(), RecursiveMode::NonRecursive)
      .expect("reserve FSEvents root");
  }
  let rx = watch(&mut h);
  h.file("outside/nested/deep.js");
  h.wait_for_change(&rx, "ctx/dirs/pkg/nested/deep.js", "ctx/dirs", |_| true);
  h.file("outside/options.js");
  h.wait_for_change(&rx, "ctx/files/config.js", "ctx/files", |_| true);
}

fn check_shared_file_edit(h: &TestHelper, rx: &Receiver<Event>, removed: Option<&str>) {
  let file = h.join("ctx/files/config.js");
  let child = h.join("ctx/dirs/pkg/options.js");
  let mut pending = vec![(file, h.join("ctx/files")), (child, h.join("ctx/dirs"))];
  let removed = removed.map(|dir| h.join(dir));
  pending.retain(|(_, dir)| Some(dir) != removed.as_ref());

  h.file("unrelated.js");
  h.file("outside/options.js");
  let deadline = Instant::now() + Duration::from_secs(5);
  let mut changes = Vec::new();
  while !pending.is_empty() {
    let event = rx
      .recv_timeout(deadline.saturating_duration_since(Instant::now()))
      .unwrap_or_else(|e| panic!("missing {pending:?}: {e}"));
    match event {
      Event::Changed(ChangedEvent::Changed(path)) => {
        assert_ne!(path, h.join("unrelated.js").as_str());
        assert!(!path.starts_with(h.join("outside").as_str()));
        if let Some(dir) = &removed {
          assert!(!path.starts_with(dir.as_str()));
        }
        changes.push(path);
      }
      Event::Aggregated(batch) => {
        if let Some(dir) = &removed {
          assert!(!batch.changed_files.contains(dir.as_str()));
        }
        pending.retain(|(path, dir)| {
          !batch.changed_files.contains(dir.as_str()) || !changes.iter().any(|p| p == path.as_str())
        });
        changes.clear();
      }
      Event::Changed(ChangedEvent::Deleted(path)) => panic!("unexpected removal of {path}"),
    }
  }
}

#[test]
fn one_edit_reaches_both_logical_paths() {
  let mut h = fixture();
  let rx = watch(&mut h);
  check_shared_file_edit(&h, &rx, None);
}

#[test]
fn removing_one_context_preserves_the_other_link_to_the_same_directory() {
  for removed in ["ctx/dirs", "ctx/files"] {
    let mut h = fixture();
    let rx = watch(&mut h);
    check_shared_file_edit(&h, &rx, None);
    h.pause();
    let rx = h.watch_since(
      (empty(), empty()),
      (empty(), once(InternedPath::from(removed))),
      (empty(), empty()),
      SystemTime::now() + Duration::from_secs(60),
    );
    check_shared_file_edit(&h, &rx, Some(removed));
  }
}
