use std::{
  sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc as std_mpsc,
  },
  time::{Duration, SystemTime},
};

use rspack_paths::InternedPath;
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
};
use tokio::{
  sync::Semaphore,
  time::{Instant, timeout, timeout_at},
};

struct NoopHandler;

impl EventHandler for NoopHandler {}

impl EventAggregateHandler for NoopHandler {
  fn on_event_handle(&self, _: FxHashSet<String>, _: FxHashSet<String>) {}
}

struct BlockingDropGuard {
  drop_entered_tx: Mutex<Option<std_mpsc::Sender<()>>>,
  allow_drop_rx: Mutex<std_mpsc::Receiver<()>>,
  released: Arc<AtomicBool>,
}

impl Drop for BlockingDropGuard {
  fn drop(&mut self) {
    if let Some(tx) = self
      .drop_entered_tx
      .lock()
      .expect("drop_entered_tx lock poisoned")
      .take()
    {
      let _ = tx.send(());
    }
    let _ = self
      .allow_drop_rx
      .lock()
      .expect("allow_drop_rx lock poisoned")
      .recv_timeout(Duration::from_secs(5));
    self.released.store(true, Ordering::SeqCst);
  }
}

#[tokio::test(flavor = "current_thread")]
async fn concurrent_close_waits_for_runtime_drop() {
  let temp = tempfile::tempdir().expect("create tempdir");
  let file_path = InternedPath::from(
    temp
      .path()
      .join("entry.js")
      .to_str()
      .expect("utf8 fixture path"),
  );
  std::fs::write(file_path.as_str(), "export default 1").expect("write entry.js");

  let (drop_entered_tx, drop_entered_rx) = std_mpsc::channel();
  let (allow_drop_tx, allow_drop_rx) = std_mpsc::channel();
  let released = Arc::new(AtomicBool::new(false));
  let entered = Arc::new(Semaphore::new(0));
  let release = Arc::new(Semaphore::new(0));

  let guard = Arc::new(BlockingDropGuard {
    drop_entered_tx: Mutex::new(Some(drop_entered_tx)),
    allow_drop_rx: Mutex::new(allow_drop_rx),
    released: Arc::clone(&released),
  });

  let ignored = FsWatcherIgnored::Function(Arc::new({
    let entered = Arc::clone(&entered);
    let release = Arc::clone(&release);
    let guard = Arc::clone(&guard);
    move |_path| {
      let entered = Arc::clone(&entered);
      let release = Arc::clone(&release);
      let guard = Arc::clone(&guard);
      Box::pin(async move {
        let _keep = guard;
        entered.add_permits(1);
        let _permit = release.acquire().await.expect("release gate closed");
        false
      })
    }
  }));
  drop(guard);

  let watcher = FsWatcher::new(FsWatcherOptions::default(), ignored);
  let watch_fut = watcher.watch(
    (std::iter::once(file_path), std::iter::empty()),
    (std::iter::empty(), std::iter::empty()),
    (std::iter::empty(), std::iter::empty()),
    SystemTime::now(),
    Box::new(NoopHandler),
    Box::new(NoopHandler),
  );

  timeout(Duration::from_secs(3), entered.acquire())
    .await
    .expect("timed out waiting for ignored task")
    .expect("entered semaphore closed")
    .forget();

  let mut close1 = watcher.close();
  let drop_entered_task =
    tokio::task::spawn_blocking(move || drop_entered_rx.recv_timeout(Duration::from_secs(3)));
  timeout(Duration::from_secs(3), async {
    let entered_res = drop_entered_task.await.expect("spawn_blocking join failed");
    assert!(entered_res.is_ok(), "actor should enter runtime drop");
  })
  .await
  .expect("timed out waiting for runtime drop");

  let mut close2 = watcher.close();
  let mut close3 = watcher.close();
  let check_deadline = Instant::now() + Duration::from_millis(100);
  assert!(
    timeout_at(check_deadline, &mut close2).await.is_err(),
    "second close() returned before runtime drop finished"
  );
  assert!(
    timeout_at(check_deadline, &mut close3).await.is_err(),
    "third close() returned before runtime drop finished"
  );
  assert!(!released.load(Ordering::SeqCst));

  let _ = allow_drop_tx.send(());
  timeout(Duration::from_secs(2), &mut close1)
    .await
    .expect("close1 timed out")
    .expect("close1 failed");
  timeout(Duration::from_secs(2), &mut close2)
    .await
    .expect("close2 timed out")
    .expect("close2 failed");
  timeout(Duration::from_secs(2), &mut close3)
    .await
    .expect("close3 timed out")
    .expect("close3 failed");
  timeout(Duration::from_secs(2), watch_fut)
    .await
    .expect("watch_fut timed out");
  assert!(released.load(Ordering::SeqCst));
}

#[derive(Clone, Default)]
struct ErrorCollector(Arc<Mutex<Vec<String>>>);

impl EventHandler for ErrorCollector {}

impl EventAggregateHandler for ErrorCollector {
  fn on_event_handle(&self, _: FxHashSet<String>, _: FxHashSet<String>) {}

  fn on_error(&self, error: rspack_error::Error) {
    self
      .0
      .lock()
      .expect("error collector lock poisoned")
      .push(error.to_string());
  }
}

#[tokio::test(flavor = "current_thread")]
async fn close_immediately_after_watching_many_dirs_completes_promptly() {
  let temp = tempfile::tempdir().expect("create tempdir");
  let mut files = Vec::with_capacity(500);
  for i in 0..500 {
    let dir = temp.path().join(format!("dir{i}"));
    std::fs::create_dir(&dir).expect("create subdir");
    let file = dir.join("mod.js");
    std::fs::write(&file, format!("export const v = {i};\n")).expect("write mod.js");
    files.push(InternedPath::from(file.to_str().expect("utf8 path")));
  }

  let errors = ErrorCollector::default();
  let watcher = FsWatcher::new(FsWatcherOptions::default(), FsWatcherIgnored::None);
  let watch_fut = watcher.watch(
    (files.into_iter(), std::iter::empty()),
    (std::iter::empty(), std::iter::empty()),
    (std::iter::empty(), std::iter::empty()),
    SystemTime::now(),
    Box::new(errors.clone()),
    Box::new(NoopHandler),
  );

  timeout(Duration::from_secs(5), watcher.close())
    .await
    .expect("close timed out after 500-dir watch")
    .expect("close failed");
  timeout(Duration::from_secs(2), watch_fut)
    .await
    .expect("watch future timed out after close");
  assert!(
    errors.0.lock().expect("lock errors").is_empty(),
    "pre-close watch should not report watcher-unavailable error"
  );
}

#[tokio::test(flavor = "current_thread")]
async fn close_after_watching_many_dirs_completes_promptly() {
  let temp = tempfile::tempdir().expect("create tempdir");
  let mut files = Vec::with_capacity(500);
  for i in 0..500 {
    let dir = temp.path().join(format!("dir{i}"));
    std::fs::create_dir(&dir).expect("create subdir");
    let file = dir.join("mod.js");
    std::fs::write(&file, format!("export const v = {i};\n")).expect("write mod.js");
    files.push(InternedPath::from(file.to_str().expect("utf8 path")));
  }

  let watcher = FsWatcher::new(FsWatcherOptions::default(), FsWatcherIgnored::None);
  timeout(
    Duration::from_secs(10),
    watcher.watch(
      (files.into_iter(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(NoopHandler),
      Box::new(NoopHandler),
    ),
  )
  .await
  .expect("watch timed out");

  timeout(Duration::from_secs(5), watcher.close())
    .await
    .expect("close timed out after 500-dir watch completed")
    .expect("close failed");
}
