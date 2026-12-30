#![cfg(target_os = "linux")]

use std::{fs::File, process::Command, sync::mpsc, time::SystemTime};

use rspack_paths::InternedPath;
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
};

const CHILD_ENV: &str = "RSPACK_WATCHER_EMFILE_CHILD";
const TEST_NAME: &str = "reports_native_emfile_init_error_via_on_error_and_closes_cleanly";
const EMFILE_ERRNO: i32 = 24;

struct ErrorRecorder(mpsc::Sender<String>);

impl EventAggregateHandler for ErrorRecorder {
  fn on_event_handle(&self, _changed_files: FxHashSet<String>, _deleted_files: FxHashSet<String>) {}

  fn on_error(&self, error: rspack_error::Error) {
    let _ = self.0.send(error.to_string());
  }
}

struct NoopEventHandler;

impl EventHandler for NoopEventHandler {}

#[test]
fn reports_native_emfile_init_error_via_on_error_and_closes_cleanly() {
  if std::env::var_os(CHILD_ENV).is_none() {
    let exe = std::env::current_exe().expect("current test executable");
    let output = Command::new("sh")
      .arg("-c")
      .arg(format!(
        "ulimit -n 128 && exec \"$1\" --exact {TEST_NAME} --nocapture"
      ))
      .arg("sh")
      .arg(&exe)
      .env(CHILD_ENV, "1")
      .output()
      .expect("spawn isolated EMFILE subprocess");

    assert!(
      output.status.success(),
      "EMFILE subprocess failed (status={:?})\nstdout:\n{}\nstderr:\n{}",
      output.status,
      String::from_utf8_lossy(&output.stdout),
      String::from_utf8_lossy(&output.stderr)
    );
    return;
  }

  let runtime = tokio::runtime::Builder::new_current_thread()
    .enable_all()
    .build()
    .expect("create test runtime");

  // Exhaust available file descriptors before constructing FsWatcher so
  // LinuxEventSource::new hits EMFILE inside inotify_init1.
  let mut held_fds = Vec::new();
  let mut hit_emfile = false;
  for _ in 0..1024 {
    match File::open("/dev/null") {
      Ok(file) => held_fds.push(file),
      Err(err) if err.raw_os_error() == Some(EMFILE_ERRNO) => {
        hit_emfile = true;
        break;
      }
      Err(err) => panic!("unexpected error while exhausting fds: {err}"),
    }
  }
  assert!(
    hit_emfile,
    "expected File::open to reach EMFILE under ulimit -n 128"
  );

  let watcher = FsWatcher::new(FsWatcherOptions::default(), FsWatcherIgnored::None);
  drop(held_fds);

  runtime.block_on(async move {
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
      .expect("first watch should report EMFILE initialization error via on_error");
    assert!(
      err1.contains("Failed to create disk watcher")
        && (err1.contains("Too many open files") || err1.contains("os error 24")),
      "unexpected error message on first watch: {err1}"
    );
    assert!(
      rx1.try_recv().is_err(),
      "first watch must invoke on_error only once"
    );

    // Repeated watch with empty path sets before close must still report the error once.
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
      .expect("repeated watch should still report initialization error");
    assert!(
      err2.contains("Failed to create disk watcher"),
      "unexpected error message on second watch: {err2}"
    );
    assert!(
      rx2.try_recv().is_err(),
      "second watch must invoke on_error only once"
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
      .expect("watch after close should report stopped error");
    assert!(
      err3.contains("stopped"),
      "unexpected error message after close: {err3}"
    );
    assert!(
      rx3.try_recv().is_err(),
      "watch after close must invoke on_error only once"
    );
  });
}
