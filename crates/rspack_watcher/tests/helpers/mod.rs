#![allow(clippy::unwrap_used)]

mod scan;

use std::{
  mem::ManuallyDrop,
  sync::{
    Arc, Condvar, Mutex,
    mpsc::{Receiver, Sender},
  },
  time::{Duration, Instant, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8PathBuf};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, TimeInfoEntries, TimeInfoEntry,
};
pub use scan::ScanBarrier;
use tempfile::TempDir;
use tokio::sync::RwLock;

pub struct TestHelper {
  /// Temporary directory for testing
  temp_dir: ManuallyDrop<TempDir>,
  /// Canonicalized path of the temporary directory
  ///
  /// on macOS, TempDir::path() returns a path with symlink (/var -> /private/var),
  /// which causes issues when matching paths. Therefore, we use the canonicalized path.
  canonicalized_temp_dir: Utf8PathBuf,
  /// File system watcher instance
  watcher: Arc<RwLock<FsWatcher>>,
}

#[derive(Debug, Clone)]
pub struct AggregatedEvent {
  pub changed_files: FxHashSet<String>,
  pub deleted_files: FxHashSet<String>,
}

impl AggregatedEvent {
  pub fn assert_changed(&self, expected: impl AsRef<str>) {
    assert!(
      self
        .changed_files
        .iter()
        .any(|path| path == expected.as_ref()),
      "Expected changed files to contain a path of '{}', but got '{:?}'",
      expected.as_ref(),
      self.changed_files
    );
  }

  pub fn assert_deleted(&self, expected: impl AsRef<str>) {
    assert!(
      self
        .deleted_files
        .iter()
        .any(|path| path == expected.as_ref()),
      "Expected deleted files to contain a path of '{}', but got '{:?}'",
      expected.as_ref(),
      self.deleted_files
    );
  }
}

#[derive(Debug, Clone)]
pub enum ChangedEvent {
  Changed(String),
  Deleted(String),
}

impl ChangedEvent {
  pub fn assert_changed(&self, expected: impl AsRef<str>) {
    match self {
      ChangedEvent::Changed(path) => assert_eq!(
        path,
        expected.as_ref(),
        "Expected changed path to be '{}', but got '{}'",
        expected.as_ref(),
        path
      ),
      ChangedEvent::Deleted(_) => panic!(
        "Expected changed event, but got deleted event for '{}'",
        expected.as_ref()
      ),
    }
  }

  pub fn assert_deleted(&self, expected: impl AsRef<str>) {
    match self {
      ChangedEvent::Deleted(path) => assert_eq!(
        path,
        expected.as_ref(),
        "Expected deleted path to be '{}', but got '{}'",
        expected.as_ref(),
        path
      ),
      ChangedEvent::Changed(_) => panic!(
        "Expected deleted event, but got changed event for '{}'",
        expected.as_ref()
      ),
    }
  }

  pub fn assert_path(&self, expected: impl AsRef<str>) {
    match self {
      ChangedEvent::Changed(path) | ChangedEvent::Deleted(path) => assert_eq!(
        path,
        expected.as_ref(),
        "Expected path to be '{}', but got '{}'",
        expected.as_ref(),
        path
      ),
    }
  }
}

pub enum Event {
  Aggregated(AggregatedEvent),
  Changed(ChangedEvent),
}

#[derive(Debug)]
pub struct WatchResult {
  pub aggregated_events: Vec<AggregatedEvent>,
  pub changed_events: Vec<ChangedEvent>,
}

static TOKIO_RUNTIME: std::sync::LazyLock<tokio::runtime::Runtime> =
  std::sync::LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
      .enable_all()
      .build()
      .expect("Failed to create Tokio runtime")
  });

impl TestHelper {
  /// Creates a new `TestHelper` instance
  pub fn new(watcher: impl FnOnce() -> FsWatcher) -> Self {
    let temp_dir = TempDir::new().expect("Failed to create temp dir");
    let canonicalized_temp_dir = temp_dir.path().canonicalize().unwrap().assert_utf8();
    let watcher = watcher();
    Self {
      temp_dir: ManuallyDrop::new(temp_dir),
      canonicalized_temp_dir,
      watcher: Arc::new(RwLock::new(watcher)),
    }
  }

  pub fn with_scan_barrier(options: rspack_watcher::FsWatcherOptions) -> (Self, ScanBarrier) {
    let (watcher, scan) = ScanBarrier::watcher(options);
    (Self::new(|| watcher), scan)
  }

  pub fn wait_for_scan(&self, scan: ScanBarrier) {
    TOKIO_RUNTIME.block_on(async {
      let watcher = self.watcher.read().await;
      scan.wait(&watcher).await;
    });
  }

  pub fn join(&self, name: &str) -> Utf8PathBuf {
    self.canonicalized_temp_dir.join(name)
  }

  pub fn file(&self, name: &str) {
    let path = self.join(name);
    std::fs::write(
      path,
      format!(
        "{}",
        SystemTime::now()
          .duration_since(SystemTime::UNIX_EPOCH)
          .unwrap()
          .as_millis()
      ),
    )
    .unwrap();
  }

  pub fn collect_events(
    &self,
    rx: Receiver<Event>,
    mut on_changed: impl FnMut(&ChangedEvent, &mut bool),
    mut on_aggregated: impl FnMut(&AggregatedEvent, &mut bool),
  ) {
    while let Ok(event) = rx.recv_timeout(std::time::Duration::from_secs(10)) {
      match event {
        Event::Aggregated(agg_event) => {
          let mut abort = false;
          on_aggregated(&agg_event, &mut abort);
          if abort {
            break;
          }
        }
        Event::Changed(chg_event) => {
          let mut abort = false;
          on_changed(&chg_event, &mut abort);
          if abort {
            break;
          }
        }
      }
    }
  }

  pub fn tick(&self, f: impl FnOnce()) {
    std::thread::sleep(std::time::Duration::from_millis(200));
    f();
  }

  /// Deliver `kind` for `name` as if the OS had reported it.
  pub fn trigger_event(&self, name: &str, kind: rspack_watcher::FsEventKind) {
    let path = InternedPath::from(self.canonicalized_temp_dir.join(name));
    self.watcher.blocking_read().trigger_event(&path, kind);
  }

  pub fn pause(&self) {
    self.watcher.blocking_read().pause().unwrap();
  }

  /// watchpack's `aggregatedChanges` / `aggregatedRemovals`.
  pub fn peek_aggregated(&self) -> (FxHashSet<String>, FxHashSet<String>) {
    self.watcher.blocking_read().peek_aggregated()
  }

  /// [`Self::peek_aggregated`], drained.
  pub fn take_aggregated(&self) -> (FxHashSet<String>, FxHashSet<String>) {
    self.watcher.blocking_read().take_aggregated()
  }

  pub fn index_sizes(&self) -> (usize, usize) {
    self.watcher.blocking_read().index_sizes()
  }

  /// watchpack's `collectTimeInfoEntries`, as `(fileTimestamps, directoryTimestamps)`.
  pub fn collect_time_info_entries(&self) -> (TimeInfoEntries, TimeInfoEntries) {
    self.watcher.blocking_read().collect_time_info_entries()
  }

  /// Raw callbacks precede the aggregate that contains their dependency.
  pub fn wait_for_change(
    &self,
    rx: &Receiver<Event>,
    source: &str,
    dependency: &str,
    ready: impl Fn(Option<&TimeInfoEntry>) -> bool,
  ) {
    let source = self.join(source);
    let dependency = self.join(dependency);
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut saw_source = false;
    let mut last = None;
    loop {
      match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(Event::Changed(ChangedEvent::Changed(path))) if path == source.as_str() => {
          saw_source = true;
        }
        Ok(Event::Aggregated(batch)) => {
          if saw_source && batch.changed_files.contains(dependency.as_str()) {
            let (files, _) = self.collect_time_info_entries();
            let entry = files.iter().find(|(path, _)| path == source.as_str());
            if ready(entry.map(|(_, entry)| entry)) {
              return;
            }
          }
          saw_source = false;
          last = Some(batch);
        }
        Ok(_) => {}
        Err(err) => panic!(
          "waiting for {source} to change {dependency}: {err}, last batch {last:?}, snapshot {:?}",
          self.collect_time_info_entries()
        ),
      }
    }
  }

  pub fn wait_for_snapshot(
    &self,
    ready: impl Fn(&TimeInfoEntries, &TimeInfoEntries) -> bool,
  ) -> (TimeInfoEntries, TimeInfoEntries) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
      let (files, dirs) = self.collect_time_info_entries();
      if ready(&files, &dirs) {
        return (files, dirs);
      }
      assert!(
        Instant::now() < deadline,
        "last snapshot: {files:?}, {dirs:?}"
      );
      std::thread::sleep(Duration::from_millis(10));
    }
  }

  /// The entry recorded for `name` (relative to the temporary directory) in
  /// `entries`, panicking when the path was never reported.
  pub fn time_info_entry<'a>(&self, entries: &'a TimeInfoEntries, name: &str) -> &'a TimeInfoEntry {
    let path = self.join(name);
    entries
      .iter()
      .find(|(entry_path, _)| entry_path == path.as_str())
      .map_or_else(
        || panic!("no time-info entry for {path}"),
        |(_, entry)| entry,
      )
  }

  /// Watches the specified files, directories, and missing paths.
  ///
  /// All paths are relative to the temporary directory.
  pub fn watch(
    &mut self,
    files: (
      impl Iterator<Item = InternedPath>,
      impl Iterator<Item = InternedPath>,
    ),
    directories: (
      impl Iterator<Item = InternedPath>,
      impl Iterator<Item = InternedPath>,
    ),
    missing: (
      impl Iterator<Item = InternedPath>,
      impl Iterator<Item = InternedPath>,
    ),
  ) -> Receiver<Event> {
    self.watch_since(files, directories, missing, SystemTime::now())
  }

  /// [`Self::watch`] with the start time of the build it follows: changes
  /// since then that the watch was not active for are reported.
  pub fn watch_since(
    &mut self,
    files: (
      impl Iterator<Item = InternedPath>,
      impl Iterator<Item = InternedPath>,
    ),
    directories: (
      impl Iterator<Item = InternedPath>,
      impl Iterator<Item = InternedPath>,
    ),
    missing: (
      impl Iterator<Item = InternedPath>,
      impl Iterator<Item = InternedPath>,
    ),
    start_time: SystemTime,
  ) -> Receiver<Event> {
    let (tx, rx) = std::sync::mpsc::channel();

    #[derive(Default)]
    struct State(Arc<Mutex<bool>>, Condvar);

    let state = Arc::new(State::default());

    macro_rules! collect_paths {
      ($expr:expr) => {{
        let left = $expr
          .0
          .map(|p| InternedPath::from(self.canonicalized_temp_dir.join(p.as_path())))
          .collect::<Vec<_>>();
        let right = $expr
          .1
          .map(|p| InternedPath::from(self.canonicalized_temp_dir.join(p.as_path())))
          .collect::<Vec<_>>();
        (left, right)
      }};
    }

    // Collect and map relative paths to absolute paths
    let files = collect_paths!(files);
    let directories = collect_paths!(directories);
    let missing = collect_paths!(missing);

    macro_rules! paths_to_iter {
      ($paths:expr) => {{ ($paths.0.into_iter(), $paths.1.into_iter()) }};
    }

    let watcher = self.watcher.clone();

    std::thread::spawn({
      let state = state.clone();
      move || {
        let (ready, cvar) = (&state.0, &state.1);

        let handle = TOKIO_RUNTIME.handle();
        handle.block_on(async {
          watcher
            .write()
            .await
            .watch(
              paths_to_iter!(files),
              paths_to_iter!(directories),
              paths_to_iter!(missing),
              start_time,
              Box::new(AggregateHandler(tx.clone())),
              Box::new(ChangeHandler(tx)),
            )
            .await;

          let mut started = ready.lock().unwrap();
          *started = true;
          cvar.notify_one();
        })
      }
    });

    struct AggregateHandler(Sender<Event>);

    impl EventAggregateHandler for AggregateHandler {
      fn on_event_handle(
        &self,
        changed_files: FxHashSet<String>,
        deleted_files: FxHashSet<String>,
      ) {
        let _ = self.0.send(Event::Aggregated(AggregatedEvent {
          changed_files,
          deleted_files,
        }));
      }
    }

    struct ChangeHandler(Sender<Event>);

    impl EventHandler for ChangeHandler {
      fn on_change(&self, changed_file: String) -> rspack_error::Result<()> {
        let _ = self
          .0
          .send(Event::Changed(ChangedEvent::Changed(changed_file)));
        Ok(())
      }

      fn on_delete(&self, deleted_file: String) -> rspack_error::Result<()> {
        let _ = self
          .0
          .send(Event::Changed(ChangedEvent::Deleted(deleted_file)));
        Ok(())
      }
    }

    // Wait until the watcher is started
    let (ready, cvar) = (&state.0, &state.1);
    let mut started = ready.lock().unwrap();
    while !*started {
      started = cvar.wait(started).unwrap();
    }

    rx
  }
}

impl Drop for TestHelper {
  fn drop(&mut self) {
    TOKIO_RUNTIME.handle().block_on(async {
      let _ = self.watcher.write().await.close().await;
    });
    // SAFETY: ManuallyDrop is not used afterwards.
    let temp_dir = unsafe { ManuallyDrop::take(&mut self.temp_dir) };

    match temp_dir.close() {
      Ok(_) => {}
      Err(e) => eprintln!("Failed to delete temp dir: {e}"),
    }
  }
}
