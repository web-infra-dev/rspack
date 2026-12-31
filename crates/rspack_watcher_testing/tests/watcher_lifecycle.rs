use std::{
  fs,
  sync::{Arc, Mutex},
  time::{Duration, Instant, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, FsWatcherOptions, IgnoredFn,
  testing::{flood_runtime_rescans, inject_non_gone_dir_error_and_inspect, watcher_counts},
};

#[derive(Clone, Default)]
struct ErrorCapture {
  errors: Arc<Mutex<Vec<String>>>,
}

impl EventAggregateHandler for ErrorCapture {
  fn on_event_handle(&self, _: FxHashSet<String>, _: FxHashSet<String>) {}

  fn on_error(&self, error: rspack_error::Error) {
    self
      .errors
      .lock()
      .expect("lock errors")
      .push(error.to_string());
  }
}

impl EventHandler for ErrorCapture {}

fn tracked_ignored(token: &Arc<()>) -> FsWatcherIgnored {
  let held = Arc::clone(token);
  let func: IgnoredFn = Arc::new(move |_path: String| {
    let _keep = Arc::clone(&held);
    Box::pin(async move { false })
  });
  FsWatcherIgnored::Function(func)
}

#[tokio::test]
async fn closing_native_watchers_releases_ignored_callback() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let dir = root.join("src");
  fs::create_dir(&dir).expect("create src");
  let file = dir.join("entry.js");
  fs::write(&file, "export default 1;").expect("write entry.js");

  let token = Arc::new(());
  assert_eq!(Arc::strong_count(&token), 1);

  for _ in 0..5 {
    let watcher = FsWatcher::new(
      FsWatcherOptions {
        follow_symlinks: true,
        poll_interval: None,
        aggregate_timeout: Some(25),
      },
      tracked_ignored(&token),
    );
    assert!(Arc::strong_count(&token) >= 2);
    watcher
      .watch(
        (
          vec![InternedPath::from(&file)].into_iter(),
          std::iter::empty(),
        ),
        (
          vec![InternedPath::from(&dir)].into_iter(),
          std::iter::empty(),
        ),
        (std::iter::empty(), std::iter::empty()),
        SystemTime::now(),
        Box::new(ErrorCapture::default()),
        Box::new(ErrorCapture::default()),
      )
      .await;
    watcher.close().await.expect("close watcher");
    assert_eq!(
      Arc::strong_count(&token),
      1,
      "ignored callback leaked immediately after close()"
    );
    drop(watcher);
    assert_eq!(
      Arc::strong_count(&token),
      1,
      "ignored callback leaked after dropping closed watcher"
    );
  }
}

#[tokio::test]
async fn dropping_native_watchers_without_close_exits_actor_and_releases_ignored_callback() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let dir = root.join("src");
  fs::create_dir(&dir).expect("create src");
  let file = dir.join("entry.js");
  fs::write(&file, "export default 1;").expect("write entry.js");

  let token = Arc::new(());
  for follow_symlinks in [false, true] {
    let watcher = FsWatcher::new(
      FsWatcherOptions {
        follow_symlinks,
        poll_interval: None,
        aggregate_timeout: Some(25),
      },
      tracked_ignored(&token),
    );
    watcher
      .watch(
        (
          vec![InternedPath::from(&file)].into_iter(),
          std::iter::empty(),
        ),
        (
          vec![InternedPath::from(&dir)].into_iter(),
          std::iter::empty(),
        ),
        (std::iter::empty(), std::iter::empty()),
        SystemTime::now(),
        Box::new(ErrorCapture::default()),
        Box::new(ErrorCapture::default()),
      )
      .await;
    drop(watcher);

    let deadline = Instant::now() + Duration::from_secs(2);
    while Arc::strong_count(&token) != 1 {
      assert!(
        Instant::now() < deadline,
        "timed out waiting for dropped watcher to release ignored callback (follow_symlinks={follow_symlinks}), count={}",
        Arc::strong_count(&token)
      );
      tokio::time::sleep(Duration::from_millis(10)).await;
    }
  }
}

#[tokio::test]
async fn double_close_and_watch_after_close_remain_safe() {
  let watcher = FsWatcher::new(FsWatcherOptions::default(), FsWatcherIgnored::None);
  watcher.close().await.expect("first close");
  watcher.close().await.expect("second close");

  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
  assert_eq!(watcher.index_sizes(), (0, 0));

  let errors = ErrorCapture::default();
  watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(errors.clone()),
      Box::new(ErrorCapture::default()),
    )
    .await;

  let captured = errors.errors.lock().expect("lock errors");
  assert_eq!(
    captured.len(),
    1,
    "expected WATCHER_UNAVAILABLE error: {captured:?}"
  );
  assert!(
    captured[0].contains("stopped"),
    "unexpected post-close watch error: {:?}",
    captured[0]
  );
}

#[tokio::test]
async fn non_gone_dir_error_on_readable_dir_does_not_reacquire_or_loop() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let dir = root.join("src");
  fs::create_dir(&dir).expect("create src");
  let file = dir.join("entry.js");
  fs::write(&file, "export default 1;").expect("write entry.js");

  let watcher = FsWatcher::new(FsWatcherOptions::default(), FsWatcherIgnored::None);
  watcher
    .watch(
      (
        vec![InternedPath::from(&file)].into_iter(),
        std::iter::empty(),
      ),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(ErrorCapture::default()),
      Box::new(ErrorCapture::default()),
    )
    .await;

  let dir_path = InternedPath::from(&dir);
  let state = inject_non_gone_dir_error_and_inspect(&watcher, &dir_path)
    .expect("watched directory should remain present");
  assert_eq!(
    state,
    (true, false, false),
    "watch-limit DirError on readable dir must keep exists=true, unreadable=false, os_watch=None"
  );

  tokio::time::timeout(Duration::from_secs(3), watcher.close())
    .await
    .expect("close timed out after non-gone DirError")
    .expect("close failed");
}

#[tokio::test]
async fn close_is_not_starved_by_runtime_rescan_backlog() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let mut files = Vec::with_capacity(64);
  for i in 0..64 {
    let dir = root.join(format!("d{i}"));
    fs::create_dir(&dir).expect("create subdir");
    let file = dir.join("mod.js");
    fs::write(&file, format!("export const v = {i};\n")).expect("write mod.js");
    files.push(InternedPath::from(&file));
  }

  let watcher = FsWatcher::new(FsWatcherOptions::default(), FsWatcherIgnored::None);
  watcher
    .watch(
      (files.into_iter(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(ErrorCapture::default()),
      Box::new(ErrorCapture::default()),
    )
    .await;

  flood_runtime_rescans(&watcher, 5_000);
  tokio::time::timeout(Duration::from_secs(3), watcher.close())
    .await
    .expect("close was starved behind runtime rescan backlog")
    .expect("close failed");
}
