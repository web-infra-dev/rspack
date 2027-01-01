#![cfg(target_os = "linux")]

use std::{
  fs::File,
  iter::{empty, once},
  process::Command,
  sync::mpsc,
  time::{Duration, SystemTime},
};

use rspack_paths::InternedPath;
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsEventKind, FsWatcher, FsWatcherOptions,
};

struct Recorder(mpsc::Sender<Result<FxHashSet<String>, String>>);

impl EventHandler for Recorder {}

impl EventAggregateHandler for Recorder {
  fn on_event_handle(&self, changed: FxHashSet<String>, _: FxHashSet<String>) {
    self.0.send(Ok(changed)).expect("send aggregate");
  }

  fn on_error(&self, error: rspack_error::Error) {
    self.0.send(Err(error.to_string())).expect("send error");
  }
}

#[test]
fn reports_timer_init_error_and_retries_after_fd_pressure() {
  // The shared timer must be uninitialized and the descriptor limit local to this process.
  const CHILD: &str = "RSPACK_TIMER_EMFILE_CHILD";
  if std::env::var_os(CHILD).is_none() {
    let status = Command::new("sh")
      .args(["-c", r#"ulimit -Sn 128 && exec "$1" --nocapture"#, "sh"])
      .arg(std::env::current_exe().expect("test executable"))
      .env(CHILD, "1")
      .status()
      .expect("run with a low descriptor limit");
    assert!(status.success(), "timer subprocess failed: {status}");
    return;
  }

  let dir = tempfile::tempdir().expect("tempdir");
  let path = dir.path().join("entry.js");
  let file = File::create(&path).expect("create entry");
  file
    .set_modified(SystemTime::UNIX_EPOCH)
    .expect("set mtime");
  let entry = InternedPath::from(path.to_str().expect("utf8 path"));
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(5),
      poll_interval: Some(60_000),
      ..Default::default()
    },
    Default::default(),
  );
  let (tx, rx) = mpsc::channel();
  let runtime = tokio::runtime::Builder::new_current_thread()
    .build()
    .expect("runtime");
  runtime.block_on(watcher.watch(
    (once(entry.clone()), empty()),
    (empty(), empty()),
    (empty(), empty()),
    SystemTime::now(),
    Box::new(Recorder(tx.clone())),
    Box::new(Recorder(tx)),
  ));

  let mut held = Vec::new();
  for _ in 0..128 {
    match File::open("/dev/null") {
      Ok(fd) => held.push(fd),
      Err(err) if err.raw_os_error() == Some(24) => break,
      Err(err) => panic!("failed to exhaust file descriptors: {err}"),
    }
  }
  assert!(held.len() < 128, "expected EMFILE");
  // Allow epoll and eventfd to open, but not timerfd.
  held.truncate(held.len() - 2);
  let edit = |mtime| {
    file.set_modified(mtime).expect("edit entry");
    watcher.trigger_event(&entry, FsEventKind::Change);
    rx.recv_timeout(Duration::from_secs(5))
      .expect("watch callback")
  };
  let now = SystemTime::now();
  let error = edit(now).expect_err("timer initialization must fail");
  assert!(
    error.contains("watcher timer") && error.contains("os error 24"),
    "{error}"
  );
  assert!(watcher.peek_aggregated().0.contains(entry.as_str()));

  // Failure must release both descriptors so one more is enough for a retry.
  held.pop();
  let changed = edit(now + Duration::from_secs(1)).expect("retry timer initialization");
  assert!(changed.contains(entry.as_str()));
  drop(held);
  runtime.block_on(watcher.close()).expect("close");
}
