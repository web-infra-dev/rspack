#![cfg(unix)]

use std::{fs, os::unix::fs::symlink, sync::Arc, time::SystemTime};

use rspack_paths::{AssertUtf8, InternedPath};
use rspack_watcher::{
  FsWatcherIgnored,
  testing::{ScanHarness, WatchOrderRecorder},
};

#[tokio::test]
async fn scan_keeps_the_link_but_skips_the_ignored_file_target() {
  let tmp = tempfile::tempdir().unwrap();
  let root = tmp.path().canonicalize().unwrap().assert_utf8();
  let ctx = root.join("ctx");
  let external = root.join("external");
  let target = external.join("config.json");
  let link = ctx.join("config.json");
  fs::create_dir(&ctx).unwrap();
  fs::create_dir(&external).unwrap();
  fs::write(&target, "{}").unwrap();
  symlink(&target, &link).unwrap();

  let ignored = FsWatcherIgnored::Function(Arc::new(move |path| {
    let ignored = path == target.as_str();
    Box::pin(async move { ignored })
  }));
  let harness = ScanHarness::new(ignored, true);
  let ctx = InternedPath::from(ctx);
  let delta = harness
    .update(
      Default::default(),
      (vec![ctx.clone()], vec![]),
      Default::default(),
      SystemTime::now(),
    )
    .await
    .unwrap();
  let recorder = WatchOrderRecorder::default();
  harness
    .scan_directory_tree(delta.dirs_to_scan, true, Some(&recorder))
    .await;
  assert_eq!(recorder.watched_dirs(), std::slice::from_ref(&ctx));
  assert!(
    harness
      .directory_state(&ctx)
      .unwrap()
      .files
      .contains(&InternedPath::from(link))
  );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn retargeting_to_an_ignored_search_only_directory_preserves_the_next_watch() {
  use std::{os::unix::fs::PermissionsExt, time::Duration};

  use rspack_util::fx_hash::FxHashSet;
  use rspack_watcher::{EventAggregateHandler, EventHandler, FsWatcher, FsWatcherOptions};
  use tokio::sync::mpsc;

  struct Recorder(mpsc::UnboundedSender<Result<FxHashSet<String>, String>>);
  impl EventHandler for Recorder {}
  impl EventAggregateHandler for Recorder {
    fn on_event_handle(&self, changed: FxHashSet<String>, _: FxHashSet<String>) {
      self.0.send(Ok(changed)).expect("send changes");
    }

    fn on_error(&self, error: rspack_error::Error) {
      self
        .0
        .send(Err(error.to_string()))
        .expect("send watch error");
    }
  }

  let tmp = tempfile::tempdir().unwrap();
  let root = tmp.path().canonicalize().unwrap().assert_utf8();
  let ctx = root.join("ctx");
  let external = root.join("external");
  let link = ctx.join("config.json");
  let source = ctx.join("index.js");
  fs::create_dir(&ctx).unwrap();
  fs::create_dir(&external).unwrap();
  fs::write(&source, "initial").unwrap();
  fs::write(root.join("original.json"), "1").unwrap();
  fs::write(external.join("config.json"), "2").unwrap();
  symlink(root.join("original.json"), &link).unwrap();
  symlink(external.join("config.json"), root.join("next")).unwrap();
  fs::set_permissions(&external, fs::Permissions::from_mode(0o111)).unwrap();

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      aggregate_timeout: Some(40),
      ..Default::default()
    },
    FsWatcherIgnored::Path(external.to_string()),
  );
  for first in [true, false] {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let added = first.then(|| InternedPath::from(ctx.as_path()));
    let empty = std::iter::empty;
    watcher
      .watch(
        (empty(), empty()),
        (added.into_iter(), empty()),
        (empty(), empty()),
        SystemTime::now() + Duration::from_secs(60),
        Box::new(Recorder(tx.clone())),
        Box::new(Recorder(tx)),
      )
      .await;
    if first {
      fs::rename(root.join("next"), &link).unwrap();
      assert_eq!(fs::read_to_string(&link).unwrap(), "2");
    } else {
      fs::write(&source, "edited").unwrap();
    }
    let changed = tokio::time::timeout(Duration::from_secs(5), rx.recv())
      .await
      .expect("context notification")
      .expect("open event channel")
      .expect("watch succeeded");
    assert!(changed.contains(ctx.as_str()));
    watcher.pause().unwrap();
  }
  fs::set_permissions(&external, fs::Permissions::from_mode(0o700)).unwrap();
  watcher.close().await.unwrap();
}
