#![cfg(unix)]

use std::{
  fs,
  iter::{empty, once},
  os::unix::fs::symlink,
  sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
  },
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
  TimeInfoEntries, TimeInfoEntry,
};
use tokio::sync::{Notify, mpsc};

#[derive(Clone)]
struct Capture(mpsc::UnboundedSender<(String, String)>);

impl EventAggregateHandler for Capture {
  fn on_event_handle(&self, changed: FxHashSet<String>, deleted: FxHashSet<String>) {
    for path in changed {
      let _ = self.0.send(("changed".into(), path));
    }
    for path in deleted {
      let _ = self.0.send(("deleted".into(), path));
    }
  }

  fn on_error(&self, err: rspack_error::Error) {
    let _ = self.0.send(("error".into(), err.to_string()));
  }
}

impl EventHandler for Capture {
  fn on_change(&self, path: String) -> rspack_error::Result<()> {
    let _ = self.0.send(("change".into(), path));
    Ok(())
  }

  fn on_delete(&self, path: String) -> rspack_error::Result<()> {
    let _ = self.0.send(("remove".into(), path));
    Ok(())
  }
}

fn has_file_entry(entries: &TimeInfoEntries, target: &Path) -> bool {
  entries
    .iter()
    .any(|(path, entry)| Path::new(path) == target && matches!(entry, TimeInfoEntry::Entry { .. }))
}

#[tokio::test(flavor = "current_thread")]
async fn deleted_cached_subdir_does_not_block_sibling_symlink_on_nested_upgrade() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let dir = root.join("src");
  let stale = dir.join("gone");
  let external = root.join("external");
  let live = dir.join("keep/index.js");
  let entry = dir.join("entry.js");

  fs::create_dir_all(&stale).expect("create src/gone");
  fs::create_dir(&external).expect("create external");
  symlink(&external, dir.join("keep")).expect("symlink src/keep");
  fs::write(&entry, "entry").expect("write entry.js");
  fs::write(&live, "before").expect("write keep/index.js");

  let armed = Arc::new(AtomicBool::new(false));
  let entered = Arc::new(Notify::new());
  let release = Arc::new(Notify::new());
  let ignored = {
    let armed = Arc::clone(&armed);
    let entered = Arc::clone(&entered);
    let release = Arc::clone(&release);
    let stale_c = stale.clone();
    FsWatcherIgnored::Function(Arc::new(move |path| {
      let pause = path == stale_c.as_str() && armed.swap(false, Ordering::SeqCst);
      let entered = Arc::clone(&entered);
      let release = Arc::clone(&release);
      Box::pin(async move {
        if pause {
          entered.notify_one();
          release.notified().await;
        }
        false
      })
    }))
  };

  let (tx, mut rx) = mpsc::unbounded_channel();
  let capture = Capture(tx);
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      poll_interval: None,
      aggregate_timeout: Some(50),
    },
    ignored,
  );

  watcher
    .watch(
      (once(InternedPath::from(entry)), empty()),
      (empty(), empty()),
      (empty(), empty()),
      SystemTime::now(),
      Box::new(capture.clone()),
      Box::new(capture.clone()),
    )
    .await;

  armed.store(true, Ordering::SeqCst);
  fs::remove_dir(&stale).expect("remove src/gone");
  tokio::time::timeout(Duration::from_secs(5), entered.notified())
    .await
    .expect("timed out waiting for stale dir removal pause");

  watcher
    .watch(
      (empty(), empty()),
      (once(InternedPath::from(dir.clone())), empty()),
      (empty(), empty()),
      SystemTime::now(),
      Box::new(capture.clone()),
      Box::new(capture),
    )
    .await;

  release.notify_one();

  let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  loop {
    while let Ok((kind, path)) = rx.try_recv() {
      assert_ne!(kind, "error", "unexpected watcher error: {path}");
    }
    let (files, _) = watcher.collect_time_info_entries();
    if has_file_entry(&files, &live) {
      break;
    }
    assert!(
      tokio::time::Instant::now() < deadline,
      "timed out waiting for sibling symlink src/keep/index.js: {files:?}"
    );
    tokio::time::sleep(Duration::from_millis(20)).await;
  }

  if cfg!(target_os = "linux") {
    fs::write(&live, "after").expect("edit keep/index.js");
    let mut saw_raw = false;
    let mut saw_aggregate = false;
    let edit_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !(saw_raw && saw_aggregate) {
      let remaining = edit_deadline.saturating_duration_since(tokio::time::Instant::now());
      let (kind, path) = tokio::time::timeout(remaining, rx.recv())
        .await
        .unwrap_or_else(|_| {
          panic!("timed out waiting for live edit on keep/index.js (raw={saw_raw}, aggregate={saw_aggregate})")
        })
        .expect("watcher channel closed");
      assert_ne!(kind, "error", "unexpected watcher error: {path}");
      saw_raw |= kind == "change" && path == live.as_str();
      saw_aggregate |= kind == "changed" && path == dir.as_str();
    }
  }

  watcher.close().await.expect("close watcher");
}

#[tokio::test(flavor = "current_thread")]
async fn unchanged_directory_symlink_emits_no_events_on_nested_upgrade() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let dir = root.join("src");
  let external = root.join("external");
  let link = dir.join("lib");
  let entry = dir.join("entry.js");
  let index = link.join("index.js");

  fs::create_dir(&dir).expect("create src");
  fs::create_dir(&external).expect("create external");
  symlink(&external, &link).expect("symlink src/lib");
  fs::write(&entry, "entry").expect("write entry.js");
  fs::write(external.join("index.js"), "lib").expect("write external/index.js");

  tokio::time::sleep(Duration::from_millis(2300)).await;

  let (tx, mut rx) = mpsc::unbounded_channel();
  let capture = Capture(tx);
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      poll_interval: None,
      aggregate_timeout: Some(50),
    },
    FsWatcherIgnored::None,
  );

  watcher
    .watch(
      (once(InternedPath::from(entry)), empty()),
      (empty(), empty()),
      (empty(), empty()),
      SystemTime::now(),
      Box::new(capture.clone()),
      Box::new(capture.clone()),
    )
    .await;

  tokio::time::sleep(Duration::from_millis(250)).await;
  while let Ok((kind, path)) = rx.try_recv() {
    assert_ne!(kind, "error", "unexpected watcher error: {path}");
  }

  watcher
    .watch(
      (empty(), empty()),
      (once(InternedPath::from(dir)), empty()),
      (empty(), empty()),
      SystemTime::now(),
      Box::new(capture.clone()),
      Box::new(capture),
    )
    .await;

  tokio::time::sleep(Duration::from_millis(500)).await;
  let (files, _) = watcher.collect_time_info_entries();
  assert!(
    has_file_entry(&files, &index),
    "src/lib/index.js must be indexed: {files:?}"
  );

  let mut events = Vec::new();
  while let Ok((kind, path)) = rx.try_recv() {
    assert_ne!(kind, "error", "unexpected watcher error: {path}");
    events.push(format!("{kind}:{path}"));
  }
  assert!(
    events.is_empty(),
    "unchanged directory symlink must not emit spurious events on nested upgrade: {events:?}"
  );

  watcher.close().await.expect("close watcher");
}

#[tokio::test(flavor = "current_thread")]
async fn mutually_linked_packages_do_not_reenter_parent_on_nested_upgrade() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let dir = root.join("a");
  let target = root.join("b");
  let entry = dir.join("index.js");
  let link = dir.join("node_modules/b");
  let start = SystemTime::now() - Duration::from_secs(1);

  fs::create_dir_all(dir.join("node_modules")).expect("create a/node_modules");
  fs::create_dir_all(target.join("node_modules")).expect("create b/node_modules");
  fs::write(&entry, "a").expect("write a/index.js");
  fs::write(target.join("index.js"), "b").expect("write b/index.js");
  symlink(&target, &link).expect("symlink a/node_modules/b -> b");
  symlink(&dir, target.join("node_modules/a")).expect("symlink b/node_modules/a -> a");

  let (tx, mut rx) = mpsc::unbounded_channel();
  let capture = Capture(tx);
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      poll_interval: None,
      aggregate_timeout: Some(50),
    },
    FsWatcherIgnored::None,
  );

  watcher
    .watch(
      (once(InternedPath::from(entry)), empty()),
      (empty(), empty()),
      (empty(), empty()),
      start,
      Box::new(capture.clone()),
      Box::new(capture.clone()),
    )
    .await;

  tokio::time::sleep(Duration::from_millis(250)).await;
  while let Ok((kind, path)) = rx.try_recv() {
    assert_ne!(kind, "error", "unexpected watcher error: {path}");
  }

  watcher
    .watch(
      (empty(), empty()),
      (once(InternedPath::from(dir.clone())), empty()),
      (empty(), empty()),
      start,
      Box::new(capture.clone()),
      Box::new(capture),
    )
    .await;

  tokio::time::sleep(Duration::from_millis(500)).await;
  let (files, _) = watcher.collect_time_info_entries();
  let hop_index = link.join("index.js");
  let cyclic_alias = link.join("node_modules/a/index.js");

  assert!(
    has_file_entry(&files, &hop_index),
    "first hop a/node_modules/b/index.js must be indexed: {files:?}"
  );
  assert!(
    !has_file_entry(&files, &cyclic_alias),
    "cyclic re-entry a/node_modules/b/node_modules/a/index.js must not be indexed: {files:?}"
  );

  let mut saw_alias_change = false;
  let mut saw_context_change = false;
  while let Ok((kind, path)) = rx.try_recv() {
    assert_ne!(kind, "error", "unexpected watcher error: {path}");
    saw_alias_change |= kind == "change" && path == cyclic_alias.as_str();
    saw_context_change |= kind == "changed" && path == dir.as_str();
  }
  assert!(
    !saw_alias_change,
    "cyclic alias a/node_modules/b/node_modules/a/index.js must not emit change"
  );
  assert!(saw_context_change, "context a must emit aggregated change");

  watcher.close().await.expect("close watcher");
}
