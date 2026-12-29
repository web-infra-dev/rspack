use std::{sync::mpsc, time::SystemTime};

use rspack_paths::InternedPath;
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler,
  testing::{MacosFlushHarness, new_watcher_with_init_error},
};

struct ErrorRecorder(mpsc::Sender<String>);

impl EventAggregateHandler for ErrorRecorder {
  fn on_event_handle(&self, _changed_files: FxHashSet<String>, _deleted_files: FxHashSet<String>) {}

  fn on_error(&self, error: rspack_error::Error) {
    let _ = self.0.send(error.to_string());
  }
}

struct NoopEventHandler;

impl EventHandler for NoopEventHandler {}

#[tokio::test]
async fn reports_init_error_via_on_error_and_closes_cleanly() {
  let expected = "Failed to create disk watcher: Too many open files (os error 24)";
  let watcher = new_watcher_with_init_error(expected);

  let (tx1, rx1) = mpsc::channel();
  watcher
    .watch(
      (
        std::iter::once(InternedPath::from("/tmp/nonexistent-watch-entry.js")),
        std::iter::empty(),
      ),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(ErrorRecorder(tx1)),
      Box::new(NoopEventHandler),
    )
    .await;

  let err1 = rx1
    .try_recv()
    .expect("first watch should forward initialization failure through on_error");
  assert!(
    err1.contains(expected),
    "unexpected error message on first watch: {err1}"
  );

  // Subsequent watch calls before close must still report the initialization failure.
  let (tx2, rx2) = mpsc::channel();
  watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(ErrorRecorder(tx2)),
      Box::new(NoopEventHandler),
    )
    .await;

  let err2 = rx2
    .try_recv()
    .expect("repeated watch should still report initialization failure");
  assert!(
    err2.contains(expected),
    "unexpected error message on second watch: {err2}"
  );

  watcher
    .close()
    .await
    .expect("close should succeed after init failure");

  let (tx3, rx3) = mpsc::channel();
  watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(ErrorRecorder(tx3)),
      Box::new(NoopEventHandler),
    )
    .await;

  let err3 = rx3
    .try_recv()
    .expect("watch after close should still report stopped error");
  assert!(
    err3.contains("stopped"),
    "unexpected error message after close: {err3}"
  );
}

#[test]
fn macos_flush_reports_errors_when_reset_watcher_fails() {
  let root = InternedPath::from("/workspace/project");
  let src = InternedPath::from("/workspace/project/src");
  let other = InternedPath::from("/beta/other");
  let mut harness = MacosFlushHarness::with_initial_registered(
    vec![(root.clone(), true)],
    vec![root.clone(), src.clone()],
  );
  harness.add_watch(other.clone(), other.clone());

  // Incremental diff fails on `other`, forcing a clean rebuild + reset_watcher().
  let result = harness.flush_with_reset_error(
    |_| false,
    |path, _| {
      (*path == other).then_some(rspack_watcher::testing::MacosOpFailure::TransientWatchError)
    },
  );
  assert!(!result.stream_running);
  assert!(result.retained_fallback);
  assert_eq!(result.reset_count, 1);
  assert!(result.registered.is_empty());
  assert_eq!(result.errors, vec![other, root, src]);
}
