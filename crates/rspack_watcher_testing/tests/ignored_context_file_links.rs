#![cfg(unix)]

use std::{fs, os::unix::fs::symlink, sync::Arc, time::SystemTime};

use rspack_paths::{AssertUtf8, InternedPath};
use rspack_watcher::{
  FsWatcherIgnored,
  testing::{ScanHarness, WatchOrderRecorder},
};

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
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
#[ignore = "Milestone 2: follow_symlinks"]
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

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn retargeting_to_an_ignored_file_removes_the_old_alias_without_indexing_the_new_one() {
  check_retarget_to_ignored_file(false).await;
}

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn retargeting_between_ignored_files_notifies_the_context_without_indexing_either() {
  check_retarget_to_ignored_file(true).await;
}

async fn check_retarget_to_ignored_file(ignore_original: bool) {
  use std::time::Duration;

  use notify::{
    Event, EventKind,
    event::{CreateKind, ModifyKind, RenameMode},
  };
  use rspack_watcher::{FsEventKind, testing::DirectoryAnalyzer};

  let tmp = tempfile::tempdir().expect("create temp dir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let ctx = root.join("ctx");
  let original = root.join("original.json");
  let ignored = root.join("ignored.json");
  let link = ctx.join("config.json");
  let staged = root.join("next");
  let marker = ctx.join("marker");
  fs::create_dir(&ctx).expect("create context");
  fs::write(&original, "1").expect("write original");
  fs::write(&ignored, "2").expect("write ignored target");
  symlink(&original, &link).expect("create link");
  symlink(&ignored, &staged).expect("stage new link");

  // A rename can replace a link with another one carrying the same, already aged mtime.
  let times = fs::FileTimes::new().set_modified(SystemTime::now() - Duration::from_secs(60));
  fs::set_times_nofollow(&link, times).expect("age original link");
  fs::set_times_nofollow(&staged, times).expect("age staged link");

  let filter = if ignore_original {
    FsWatcherIgnored::Paths(vec![original.to_string(), ignored.to_string()])
  } else {
    FsWatcherIgnored::Path(ignored.to_string())
  };
  let mut analyzer = DirectoryAnalyzer::with_options(filter, true);
  let ctx = InternedPath::from(ctx);
  let original = InternedPath::from(original);
  let ignored = InternedPath::from(ignored);
  let alias = InternedPath::from(link.as_path());
  analyzer
    .register_and_scan_context(ctx.clone(), SystemTime::now())
    .await
    .expect("scan context");
  if ignore_original {
    assert!(analyzer.context_link_aliases(&original).is_empty());
  } else {
    assert_eq!(
      analyzer.context_link_aliases(&original),
      std::slice::from_ref(&alias)
    );
  }

  // A duplicate event for the scanned target must still be deduplicated.
  let rename = Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::To)))
    .add_path(link.clone().into_std_path_buf());
  analyzer.on_native_event(rename.clone());
  fs::write(&marker, "change").expect("write marker");
  analyzer.on_native_event(
    Event::new(EventKind::Create(CreateKind::File)).add_path(marker.clone().into_std_path_buf()),
  );
  let batch = tokio::time::timeout(Duration::from_secs(5), analyzer.next_event_batch())
    .await
    .expect("marker event");
  assert_eq!(
    batch.raw,
    [(InternedPath::from(marker), FsEventKind::Create)]
  );

  fs::rename(staged, &link).expect("retarget link");
  analyzer.on_native_event(rename);
  let events = tokio::time::timeout(Duration::from_secs(5), analyzer.next_events())
    .await
    .expect("retarget event");
  assert!(events.contains(&(ctx, FsEventKind::Change)));
  assert!(analyzer.context_link_aliases(&original).is_empty());
  assert!(analyzer.context_link_aliases(&ignored).is_empty());
}
