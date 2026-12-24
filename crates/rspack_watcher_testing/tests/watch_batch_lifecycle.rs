use std::{
  fs,
  sync::{Arc, Mutex},
  time::{Duration, SystemTime},
};

use rspack_paths::{InternedPath, Utf8Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, FsWatcherOptions, TimeInfoEntry,
};
use tokio::{
  sync::Semaphore,
  time::{sleep, timeout},
};

#[derive(Clone, Default)]
struct EventLog(Arc<Mutex<Vec<String>>>);

impl EventLog {
  fn push(&self, kind: &str, path: &str) {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    self
      .0
      .lock()
      .expect("event log poisoned")
      .push(format!("{kind}:{name}"));
  }

  fn snapshot(&self) -> Vec<String> {
    self.0.lock().expect("event log poisoned").clone()
  }
}

impl EventHandler for EventLog {
  fn on_change(&self, path: String) -> rspack_error::Result<()> {
    self.push("raw-change", &path);
    Ok(())
  }

  fn on_delete(&self, path: String) -> rspack_error::Result<()> {
    self.push("raw-remove", &path);
    Ok(())
  }
}

impl EventAggregateHandler for EventLog {
  fn on_event_handle(&self, changes: FxHashSet<String>, removed: FxHashSet<String>) {
    let mut changed: Vec<_> = changes.into_iter().collect();
    changed.sort();
    for path in changed {
      self.push("change", &path);
    }
    let mut deleted: Vec<_> = removed.into_iter().collect();
    deleted.sort();
    for path in deleted {
      self.push("delete", &path);
    }
  }

  fn on_error(&self, err: rspack_error::Error) {
    panic!("unexpected watcher error: {err:?}");
  }
}

fn age_file(path: &str) {
  let old = SystemTime::now() - Duration::from_secs(60);
  fs::File::options()
    .write(true)
    .open(Utf8Path::new(path))
    .expect("open fixture file")
    .set_modified(old)
    .expect("age fixture file mtime");
}

fn age_dir(path: &str) {
  let old = SystemTime::now() - Duration::from_secs(60);
  let mut options = fs::File::options();
  #[cfg(windows)]
  {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    options.write(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
  }
  #[cfg(not(windows))]
  options.read(true);
  options
    .open(Utf8Path::new(path))
    .expect("open fixture directory")
    .set_modified(old)
    .expect("age fixture directory mtime");
}

fn empty_paths() -> (
  std::iter::Empty<InternedPath>,
  std::iter::Empty<InternedPath>,
) {
  (std::iter::empty(), std::iter::empty())
}

fn gated_ignored(
  gate_file_name: &'static str,
) -> (FsWatcherIgnored, Arc<Semaphore>, Arc<Semaphore>) {
  let entered = Arc::new(Semaphore::new(0));
  let release = Arc::new(Semaphore::new(0));
  let ignored = FsWatcherIgnored::Function(Arc::new({
    let entered = Arc::clone(&entered);
    let release = Arc::clone(&release);
    move |p| {
      let entered = Arc::clone(&entered);
      let release = Arc::clone(&release);
      Box::pin(async move {
        if Utf8Path::new(&p).file_name() == Some(gate_file_name) {
          entered.add_permits(1);
          let _permit = release.acquire().await.expect("release gate closed");
        }
        false
      })
    }
  }));
  (ignored, entered, release)
}

#[tokio::test(flavor = "current_thread")]
async fn withdrawn_file_edit_during_async_watch_batch_never_notifies_handlers() {
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp.path();
  let path = |s: &str| InternedPath::from(root.join(s).to_str().expect("utf8 path"));

  let old_js = path("old.js");
  let out_dir = path("out");
  let gate_js = path("out/gate.js");
  fs::write(old_js.as_str(), "1").expect("write old.js");
  fs::create_dir(out_dir.as_str()).expect("create out dir");
  fs::write(gate_js.as_str(), "2").expect("write gate.js");
  age_file(old_js.as_str());
  age_file(gate_js.as_str());
  age_dir(out_dir.as_str());
  #[cfg(target_os = "macos")]
  sleep(Duration::from_millis(250)).await;

  let (ignored, entered, release) = gated_ignored("gate.js");
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(30),
      ..Default::default()
    },
    ignored,
  );
  let first = EventLog::default();
  let second = EventLog::default();
  let start = SystemTime::now();

  watcher
    .watch(
      (std::iter::once(old_js.clone()), std::iter::empty()),
      empty_paths(),
      empty_paths(),
      start,
      Box::new(first.clone()),
      Box::new(first.clone()),
    )
    .await;
  watcher.pause().expect("pause watcher");

  let update = watcher.watch(
    (
      std::iter::once(gate_js.clone()),
      std::iter::once(old_js.clone()),
    ),
    empty_paths(),
    empty_paths(),
    start,
    Box::new(second.clone()),
    Box::new(second.clone()),
  );

  timeout(Duration::from_secs(3), entered.acquire())
    .await
    .expect("timed out waiting for gate.js ignored check")
    .expect("entered semaphore closed")
    .forget();
  fs::write(old_js.as_str(), "123").expect("edit old.js");
  sleep(Duration::from_millis(300)).await;
  let first_events = first.snapshot();
  let second_before = second.snapshot();
  assert!(
    !first_events.iter().any(|ev| ev.ends_with(":old.js")),
    "first={first_events:?}"
  );
  assert!(
    !second_before.iter().any(|ev| ev.ends_with(":old.js")),
    "second(before)={second_before:?}"
  );

  release.add_permits(1);
  timeout(Duration::from_secs(2), update)
    .await
    .expect("watch batch should finish after gate release");
  sleep(Duration::from_millis(150)).await;

  let (files, _) = watcher.collect_time_info_entries();
  assert!(!files.iter().any(|(p, _)| p == old_js.as_str()));
  assert!(files.iter().any(|(p, _)| p == gate_js.as_str()));
  let first_after = first.snapshot();
  let second_after = second.snapshot();
  assert!(
    !first_after.iter().any(|ev| ev.ends_with(":old.js")),
    "first={first_after:?}"
  );
  assert!(
    !second_after.iter().any(|ev| ev.ends_with(":old.js")),
    "second(after)={second_after:?}"
  );

  watcher.close().await.expect("close watcher");
}

#[tokio::test(flavor = "current_thread")]
async fn deleting_directory_during_blocked_initial_scan_completes_watch_future() {
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp.path();
  let path = |s: &str| InternedPath::from(root.join(s).to_str().expect("utf8 path"));

  let old_js = path("old.js");
  let out_dir = path("out");
  let gate_js = path("out/gate.js");
  fs::write(old_js.as_str(), "1").expect("write old.js");
  fs::create_dir(out_dir.as_str()).expect("create out dir");
  fs::write(gate_js.as_str(), "2").expect("write gate.js");
  age_file(old_js.as_str());
  age_file(gate_js.as_str());
  age_dir(out_dir.as_str());

  let (ignored, entered, release) = gated_ignored("gate.js");
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(30),
      ..Default::default()
    },
    ignored,
  );
  let first = EventLog::default();
  let second = EventLog::default();
  let start = SystemTime::now();

  watcher
    .watch(
      (std::iter::once(old_js), std::iter::empty()),
      empty_paths(),
      empty_paths(),
      start,
      Box::new(first.clone()),
      Box::new(first),
    )
    .await;
  watcher.pause().expect("pause watcher");

  let update = watcher.watch(
    empty_paths(),
    (std::iter::once(out_dir.clone()), std::iter::empty()),
    empty_paths(),
    start,
    Box::new(second.clone()),
    Box::new(second.clone()),
  );

  timeout(Duration::from_secs(3), entered.acquire())
    .await
    .expect("timed out waiting for gate.js ignored check")
    .expect("entered semaphore closed")
    .forget();
  fs::remove_dir_all(out_dir.as_str()).expect("remove out dir");
  sleep(Duration::from_millis(300)).await;

  release.add_permits(1);
  timeout(Duration::from_secs(2), update)
    .await
    .expect("watch future should resolve after blocked initial scan is cancelled");
  sleep(Duration::from_millis(150)).await;

  let (_, dirs) = watcher.collect_time_info_entries();
  assert!(
    dirs
      .iter()
      .any(|(p, e)| p == out_dir.as_str() && *e == TimeInfoEntry::Null),
    "dirs={dirs:?}"
  );
  assert!(
    second.snapshot().iter().any(|ev| ev == "delete:out"),
    "second={:?}",
    second.snapshot()
  );

  watcher.close().await.expect("close watcher");
}

async fn run_absent_file_with_missing_suffix(suffix: &str) -> Vec<String> {
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp.path();
  let absent = InternedPath::from(root.join("absent").to_str().expect("utf8 path"));
  let missing_spelling = InternedPath::from(format!("{}{suffix}", absent.as_str()));
  let marker = InternedPath::from(root.join("marker.js").to_str().expect("utf8 path"));
  fs::write(marker.as_str(), "marker").expect("write marker.js");
  age_file(marker.as_str());
  #[cfg(target_os = "macos")]
  sleep(Duration::from_millis(250)).await;

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(30),
      ..Default::default()
    },
    FsWatcherIgnored::None,
  );
  let log = EventLog::default();
  watcher
    .watch(
      (vec![absent.clone(), marker].into_iter(), std::iter::empty()),
      empty_paths(),
      (std::iter::once(missing_spelling), std::iter::empty()),
      SystemTime::now(),
      Box::new(log.clone()),
      Box::new(log.clone()),
    )
    .await;
  sleep(Duration::from_millis(200)).await;

  let (files, _) = watcher.collect_time_info_entries();
  assert!(
    files
      .iter()
      .any(|(p, e)| p == absent.as_str() && *e == TimeInfoEntry::Null),
    "files={files:?}"
  );
  watcher.close().await.expect("close watcher");
  log.snapshot()
}

#[tokio::test(flavor = "current_thread")]
async fn exact_missing_masks_absent_file_initial_removal() {
  let exact = run_absent_file_with_missing_suffix("").await;
  assert!(
    !exact.iter().any(|ev| ev.ends_with(":absent")),
    "exact={exact:?}"
  );
}

// On non-Unix targets `InternedPath` hashes and interns by normalized path
// components, so `absent/` and `absent` collapse to the same `InternedPath`
// before reaching `FsWatcher::watch`.
#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn trailing_slash_missing_does_not_mask_absent_file_initial_removal() {
  let with_slash = run_absent_file_with_missing_suffix("/").await;
  assert!(
    with_slash.iter().any(|ev| ev == "raw-remove:absent")
      && with_slash.iter().any(|ev| ev == "delete:absent"),
    "with_slash={with_slash:?}"
  );
}

#[tokio::test(flavor = "current_thread")]
async fn missing_without_trailing_slash_masks_trailing_slash_absent_directory() {
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp.path();
  let out = InternedPath::from(root.join("out").to_str().expect("utf8 path"));
  let out_slash = InternedPath::from(format!("{}/", out.as_str()));

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(30),
      ..Default::default()
    },
    FsWatcherIgnored::None,
  );
  let log = EventLog::default();
  watcher
    .watch(
      empty_paths(),
      (std::iter::once(out_slash), std::iter::empty()),
      (std::iter::once(out), std::iter::empty()),
      SystemTime::now(),
      Box::new(log.clone()),
      Box::new(log.clone()),
    )
    .await;
  sleep(Duration::from_millis(200)).await;

  assert!(log.snapshot().is_empty(), "log={:?}", log.snapshot());
  watcher.close().await.expect("close watcher");
}

#[tokio::test(flavor = "current_thread")]
async fn new_file_edit_during_async_watch_batch_notifies_second_handler_not_first() {
  let temp_old = tempfile::tempdir().expect("create old tempdir");
  let temp_new = tempfile::tempdir().expect("create new tempdir");
  let old_js = InternedPath::from(temp_old.path().join("old.js").to_str().expect("utf8 path"));
  let out_dir = InternedPath::from(temp_new.path().join("out").to_str().expect("utf8 path"));
  let item0 = InternedPath::from(
    temp_new
      .path()
      .join("out/0.js")
      .to_str()
      .expect("utf8 path"),
  );
  let gate_js = InternedPath::from(
    temp_new
      .path()
      .join("out/gate.js")
      .to_str()
      .expect("utf8 path"),
  );
  fs::write(old_js.as_str(), "1").expect("write old.js");
  fs::create_dir(out_dir.as_str()).expect("create out dir");
  fs::write(item0.as_str(), "v1").expect("write 0.js");
  fs::write(gate_js.as_str(), "2").expect("write gate.js");
  age_file(old_js.as_str());
  age_file(item0.as_str());
  age_file(gate_js.as_str());
  age_dir(out_dir.as_str());
  #[cfg(target_os = "macos")]
  sleep(Duration::from_millis(250)).await;

  let (ignored, entered, release) = gated_ignored("gate.js");
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(30),
      ..Default::default()
    },
    ignored,
  );
  let first = EventLog::default();
  let second = EventLog::default();
  let start = SystemTime::now();

  watcher
    .watch(
      (std::iter::once(old_js.clone()), std::iter::empty()),
      empty_paths(),
      empty_paths(),
      start,
      Box::new(first.clone()),
      Box::new(first.clone()),
    )
    .await;
  watcher.pause().expect("pause watcher");

  let update = watcher.watch(
    (
      vec![item0.clone(), gate_js.clone()].into_iter(),
      std::iter::once(old_js.clone()),
    ),
    empty_paths(),
    empty_paths(),
    start,
    Box::new(second.clone()),
    Box::new(second.clone()),
  );

  timeout(Duration::from_secs(3), entered.acquire())
    .await
    .expect("timed out waiting for gate.js ignored check")
    .expect("entered semaphore closed")
    .forget();
  fs::write(item0.as_str(), "v2").expect("edit 0.js");
  sleep(Duration::from_millis(250)).await;

  release.add_permits(1);
  timeout(Duration::from_secs(2), update)
    .await
    .expect("watch batch should finish after gate release");
  sleep(Duration::from_millis(250)).await;

  let first_events = first.snapshot();
  let second_events = second.snapshot();
  assert!(
    !first_events
      .iter()
      .any(|ev| ev.ends_with(":0.js") || ev.ends_with(":old.js")),
    "first={first_events:?}"
  );
  assert!(
    second_events.iter().any(|ev| ev == "raw-change:0.js")
      && second_events.iter().any(|ev| ev == "change:0.js"),
    "second={second_events:?}"
  );

  watcher.close().await.expect("close watcher");
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "current_thread")]
async fn unreadable_0o111_dir_watch_error_routes_to_second_handler_not_first() {
  use std::os::unix::fs::PermissionsExt;

  struct RestorePermissionsOnDrop(InternedPath, u32);
  impl Drop for RestorePermissionsOnDrop {
    fn drop(&mut self) {
      let _ = fs::set_permissions(self.0.as_str(), fs::Permissions::from_mode(self.1));
    }
  }

  #[derive(Clone, Default)]
  struct ErrorEventLog {
    events: Arc<Mutex<Vec<String>>>,
    errors: Arc<Mutex<Vec<String>>>,
  }
  impl ErrorEventLog {
    fn push(&self, kind: &str, path: &str) {
      let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
      self
        .events
        .lock()
        .expect("events lock poisoned")
        .push(format!("{kind}:{name}"));
    }
    fn events(&self) -> Vec<String> {
      self.events.lock().expect("events lock poisoned").clone()
    }
    fn errors(&self) -> Vec<String> {
      self.errors.lock().expect("errors lock poisoned").clone()
    }
  }
  impl EventHandler for ErrorEventLog {
    fn on_change(&self, path: String) -> rspack_error::Result<()> {
      self.push("raw-change", &path);
      Ok(())
    }
    fn on_delete(&self, path: String) -> rspack_error::Result<()> {
      self.push("raw-remove", &path);
      Ok(())
    }
  }
  impl EventAggregateHandler for ErrorEventLog {
    fn on_event_handle(&self, changes: FxHashSet<String>, removed: FxHashSet<String>) {
      for path in changes {
        self.push("change", &path);
      }
      for path in removed {
        self.push("delete", &path);
      }
    }
    fn on_error(&self, err: rspack_error::Error) {
      self
        .errors
        .lock()
        .expect("errors lock poisoned")
        .push(err.to_string());
    }
  }

  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp.path();
  let path = |s: &str| InternedPath::from(root.join(s).to_str().expect("utf8 path"));

  let old_js = path("old.js");
  let locked = path("locked");
  let config_js = path("locked/config.js");
  fs::write(old_js.as_str(), "1").expect("write old.js");
  fs::create_dir(locked.as_str()).expect("create locked dir");
  fs::write(config_js.as_str(), "export default 1").expect("write config.js");
  age_file(old_js.as_str());
  age_file(config_js.as_str());

  let _restore = RestorePermissionsOnDrop(locked.clone(), 0o700);
  fs::set_permissions(locked.as_str(), fs::Permissions::from_mode(0o111)).expect("chmod 0o111");
  if fs::read_dir(locked.as_str()).is_ok() {
    return;
  }

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(30),
      ..Default::default()
    },
    FsWatcherIgnored::Function(Arc::new(|_| Box::pin(async { false }))),
  );
  let first = ErrorEventLog::default();
  let second = ErrorEventLog::default();
  let start = SystemTime::now();

  watcher
    .watch(
      (std::iter::once(old_js), std::iter::empty()),
      empty_paths(),
      empty_paths(),
      start,
      Box::new(first.clone()),
      Box::new(first.clone()),
    )
    .await;
  watcher.pause().expect("pause watcher");

  watcher
    .watch(
      (std::iter::once(config_js), std::iter::empty()),
      empty_paths(),
      empty_paths(),
      start,
      Box::new(second.clone()),
      Box::new(second.clone()),
    )
    .await;
  sleep(Duration::from_millis(250)).await;

  assert!(
    first.errors().is_empty(),
    "first errors={:?}",
    first.errors()
  );
  assert!(
    !first.events().iter().any(|ev| ev.ends_with(":config.js")),
    "first events={:?}",
    first.events()
  );
  assert!(
    !second.errors().is_empty(),
    "second should receive watch error for 0o111 dir"
  );
  assert!(
    !second
      .events()
      .iter()
      .any(|ev| ev.ends_with("change:config.js")),
    "second events={:?}",
    second.events()
  );

  watcher.close().await.expect("close watcher");
}
