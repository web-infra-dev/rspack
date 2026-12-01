mod analyzer;
mod directory_watcher;
mod disk_watcher;
mod events;
mod executor;
mod ignored;
mod scan;
mod subscriptions;
mod time;
mod trigger;
mod watcher_manager;

#[cfg(feature = "testing")]
#[doc(hidden)]
pub mod testing;

use std::{
  future::Future,
  path::PathBuf,
  pin::Pin,
  sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
  },
  time::SystemTime,
};

use analyzer::{Analyzer, RecommendedAnalyzer};
use disk_watcher::DiskWatcher;
use executor::{Aggregated, Executor};
use ignored::IgnoredMatcher;
pub use ignored::{FsWatcherIgnored, FsWatcherIgnoredItem, IgnoredFn};
use rspack_error::Result;
use rspack_paths::InternedPath;
use rspack_util::{
  fx_hash::{FxHashMap, FxHashSet as HashSet},
  time::system_time_to_millis,
};
use subscriptions::WatchpackState;
use tokio::sync::{mpsc, oneshot};
use trigger::Trigger;
use watcher_manager::WatcherManager;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct WatchPattern {
  path: InternedPath,
  mode: notify::RecursiveMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FsEventKind {
  Change,
  Remove,
  Create,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FsEvent {
  pub path: InternedPath,
  pub kind: FsEventKind,
}

/// One value of watchpack's `TimeInfoEntries` map (`types/index.d.ts`):
/// `Entry | OnlySafeTimeEntry | ExistenceOnlyTimeEntry | null`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimeInfoEntry {
  Entry {
    safe_time: u64,
    timestamp: u64,
    accuracy: u64,
  },
  OnlySafeTimeEntry {
    safe_time: u64,
  },
  /// Known to exist, with no time info (`{}`).
  ExistenceOnlyTimeEntry,
  /// A watched path absent on disk.
  Null,
}

/// watchpack's `TimeInfoEntries`, as `(path, entry)` rows.
pub type TimeInfoEntries = Vec<(String, TimeInfoEntry)>;

pub(crate) type EventBatch = Vec<FsEvent>;

pub(crate) struct ResolvedEvents {
  pub dependencies: EventBatch,
  pub raw: Option<FsEvent>,
  pub recovered: EventBatch,
  pub context_removal: Option<InternedPath>,
}

/// `EventAggregateHandler` is a trait for handling aggregated file system events.
/// It provides methods to handle changes and deletions of files, as well as errors.
/// Implementors of this trait can define custom behavior for these events.
/// The default implementation does nothing for the `on_error` method.
/// This trait is intended to be used with the file system watcher to aggregate events
/// and handle them in a single place.
pub trait EventAggregateHandler {
  /// Handle a batch of file system events.
  fn on_event_handle(&self, _changed_files: HashSet<String>, _deleted_files: HashSet<String>);

  /// Handle an error that occurs during file system watching.
  fn on_error(&self, _error: rspack_error::Error) {
    // Default implementation does nothing.
  }
}

/// `EventHandler` is a trait for handling individual file system events.
/// It provides methods to handle changes and deletions of files.
pub trait EventHandler {
  /// Handle a change in a file.
  fn on_change(&self, _changed_file: String) -> rspack_error::Result<()> {
    Ok(())
  }

  /// Handle a deletion of a file.
  fn on_delete(&self, _deleted_file: String) -> rspack_error::Result<()> {
    Ok(())
  }

  /// A removed context entry changes its parent directory's contents.
  fn on_context_remove(&self, removed_file: String) -> rspack_error::Result<()> {
    self.on_change(removed_file)
  }
}

/// `FsWatcherOptions` contains options for configuring the file system watcher.
#[derive(Debug, Default)]
pub struct FsWatcherOptions {
  /// Whether to follow symbolic links when watching files.
  pub follow_symlinks: bool,

  /// The interval in milliseconds to poll for changes.
  pub poll_interval: Option<u32>,

  /// The timeout in milliseconds to aggregate events.
  pub aggregate_timeout: Option<u32>,
}

const WATCHER_UNAVAILABLE: &str =
  "The watcher has been stopped and cannot accept new watch requests";

pub(crate) const USE_DIRECTORY_WATCHES: bool =
  cfg!(not(any(target_os = "macos", target_os = "windows")));

#[inline(never)]
pub(crate) fn spawn_current_thread_runtime(
  name: &str,
  fut: Pin<Box<dyn Future<Output = ()> + Send>>,
) {
  std::thread::Builder::new()
    .name(name.to_string())
    .spawn(move || {
      let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(8)
        .enable_all()
        .build()
        .expect("create watcher runtime");

      runtime.block_on(fut);
    })
    .expect("spawn watcher thread");
}

#[inline(never)]
fn merge_watch_patterns(
  explicit: Vec<WatchPattern>,
  nested_dirs: Vec<InternedPath>,
) -> Vec<WatchPattern> {
  let mut by_path: FxHashMap<PathBuf, (InternedPath, notify::RecursiveMode)> =
    FxHashMap::with_capacity_and_hasher(explicit.len() + nested_dirs.len(), Default::default());
  for pattern in explicit {
    let path = watcher_manager::normalize_dir_path(&pattern.path);
    // Preserve interior separators (e.g. `//`) from explicit subscriptions so
    // OS events keep the caller's path spelling, while still stripping trailing `/`.
    let key = pattern.path.as_path().to_path_buf();
    let preserved = if key == path.as_path() && pattern.path != path {
      // Only trailing slash differed (`assets/` vs `assets`), or interior `//` existed.
      let bytes = pattern.path.as_os_str().as_encoded_bytes();
      if bytes.windows(2).any(|w| w == b"//") {
        let trimmed = pattern
          .path
          .as_os_str()
          .to_string_lossy()
          .trim_end_matches('/')
          .to_string();
        if trimmed.is_empty() {
          path
        } else {
          InternedPath::from(trimmed.as_str())
        }
      } else {
        path
      }
    } else {
      pattern.path
    };
    by_path
      .entry(key)
      .and_modify(|(_, mode)| {
        if pattern.mode == notify::RecursiveMode::Recursive {
          *mode = notify::RecursiveMode::Recursive;
        }
      })
      .or_insert((preserved, pattern.mode));
  }
  for path in nested_dirs {
    let path = watcher_manager::normalize_dir_path(&path);
    by_path
      .entry(path.as_path().to_path_buf())
      .or_insert((path, notify::RecursiveMode::NonRecursive));
  }
  by_path
    .into_values()
    .map(|(path, mode)| WatchPattern { path, mode })
    .collect()
}

enum WatcherOp {
  Watch {
    files: (Vec<InternedPath>, Vec<InternedPath>),
    directories: (Vec<InternedPath>, Vec<InternedPath>),
    missing: (Vec<InternedPath>, Vec<InternedPath>),
    start_time: SystemTime,
    event_aggregate_handler: Box<dyn EventAggregateHandler + Send>,
    event_handler: Box<dyn EventHandler + Send>,
    done: oneshot::Sender<()>,
  },
  Close {
    done: oneshot::Sender<Result<()>>,
  },
}

pub struct FsWatcher {
  paused: Arc<AtomicBool>,
  trigger: Arc<Mutex<Option<Arc<Trigger>>>>,
  op_tx: mpsc::UnboundedSender<WatcherOp>,
  /// Shared with the owner thread's [`FsWatcherInner`], so the synchronous
  /// napi getter can read time info without awaiting the op channel.
  state: Arc<WatchpackState>,
  /// Shared with the executor for the same reason: `getInfo()` drains it.
  aggregated: Aggregated,
  #[cfg(feature = "testing")]
  executor_trace: testing::ExecutorTrace,
  #[cfg(feature = "testing")]
  disk_watch_counters: Arc<disk_watcher::DiskWatchCounters>,
}

struct FsWatcherInner {
  state: Arc<WatchpackState>,
  disk_watcher: Arc<Mutex<DiskWatcher>>,
  executor: Executor,
  analyzer: Arc<RecommendedAnalyzer>,
  trigger: Arc<Mutex<Option<Arc<Trigger>>>>,
}

impl FsWatcher {
  /// Creates a new [`FsWatcher`] instance with the specified options and ignored paths.
  pub fn new(options: FsWatcherOptions, ignored: FsWatcherIgnored) -> Self {
    let (tx, rx) = mpsc::unbounded_channel();

    let matcher = Arc::new(IgnoredMatcher::new(ignored));
    let manager = Arc::new(WatcherManager::new(matcher, options.follow_symlinks));
    let state = Arc::new(WatchpackState::new(Arc::clone(&manager)));
    let disk_watcher_cell = USE_DIRECTORY_WATCHES.then(|| Arc::new(OnceLock::new()));
    let trigger = Arc::new(Trigger::new(manager, tx, disk_watcher_cell.clone()));
    let analyzer = Arc::clone(&trigger.analyzer);
    let disk_watcher = Arc::new(Mutex::new(DiskWatcher::new(
      options.follow_symlinks,
      options.poll_interval,
      trigger.clone(),
    )));
    if let Some(cell) = disk_watcher_cell {
      let _ = cell.set(Arc::clone(&disk_watcher));
    }
    #[cfg(feature = "testing")]
    let disk_watch_counters = disk_watcher.lock().expect("lock disk watcher").counters();
    let paused = Arc::new(AtomicBool::new(false));
    let executor = Executor::new(rx, options.aggregate_timeout, Arc::clone(&paused));
    let aggregated = executor.aggregated();
    #[cfg(feature = "testing")]
    let executor_trace = executor.trace();
    let trigger = Arc::new(Mutex::new(Some(trigger)));

    let inner = FsWatcherInner {
      state: Arc::clone(&state),
      disk_watcher,
      executor,
      analyzer,
      trigger: Arc::clone(&trigger),
    };

    Self {
      paused,
      trigger,
      op_tx: spawn_owner_thread(inner),
      state,
      aggregated,
      #[cfg(feature = "testing")]
      executor_trace,
      #[cfg(feature = "testing")]
      disk_watch_counters,
    }
  }

  /// watchpack's `aggregatedChanges` / `aggregatedRemovals`: the events that
  /// arrived since the last aggregated batch, typically while paused. Read,
  /// not drained, so a caller peeking at them cannot swallow the batch they
  /// are about to be delivered in.
  pub fn peek_aggregated(&self) -> (HashSet<String>, HashSet<String>) {
    let files = self.aggregated.lock().expect("aggregated sets poisoned");
    (files.changed.clone(), files.deleted.clone())
  }

  /// [`Self::peek_aggregated`], drained: for the build that folds these events in,
  /// so they are not delivered again as a batch of their own on resume.
  /// Events arriving afterwards are kept.
  pub fn take_aggregated(&self) -> (HashSet<String>, HashSet<String>) {
    let files = std::mem::take(&mut *self.aggregated.lock().expect("aggregated sets poisoned"));
    (files.changed, files.deleted)
  }

  /// watchpack's `collectTimeInfoEntries`, as `(fileTimestamps, directoryTimestamps)`.
  pub fn collect_time_info_entries(&self) -> (TimeInfoEntries, TimeInfoEntries) {
    self.state.collect_time_info_entries()
  }

  /// How many directories index recorded paths (with their entries), and how
  /// many index registered ones, so tests can check they are reclaimed.
  #[doc(hidden)]
  pub fn index_sizes(&self) -> (usize, usize) {
    self.state.index_sizes()
  }

  /// Starts the file system watcher.
  ///
  /// # Arguments
  /// * `files` - An tuple of iterators for files to watch (added, removed).
  /// * `directories` - An tuple of iterators for directories to watch (added, removed).
  /// * `missing` - An tuple of iterators for missing paths to watch (added, removed).
  /// * `event_aggregate_handler` - A boxed trait object for handling aggregated events.
  /// * `event_handler` - A boxed trait object for handling individual events.
  pub fn watch(
    &self,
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
    event_aggregate_handler: Box<dyn EventAggregateHandler + Send>,
    event_handler: Box<dyn EventHandler + Send>,
  ) -> Pin<Box<dyn Future<Output = ()> + Send>> {
    let (done_tx, done_rx) = oneshot::channel();

    let send_result = self.op_tx.send(WatcherOp::Watch {
      files: (files.0.collect(), files.1.collect()),
      directories: (directories.0.collect(), directories.1.collect()),
      missing: (missing.0.collect(), missing.1.collect()),
      start_time,
      event_aggregate_handler,
      event_handler,
      done: done_tx,
    });
    if let Err(send_error) = send_result
      && let WatcherOp::Watch {
        event_aggregate_handler,
        ..
      } = send_error.0
    {
      event_aggregate_handler.on_error(rspack_error::error!("{WATCHER_UNAVAILABLE}"));
    }

    Box::pin(async move {
      let _ = done_rx.await;
    })
  }

  /// Closes the file system watcher, stopping all background tasks and releasing resources.
  pub fn close(&self) -> Pin<Box<dyn Future<Output = Result<()>> + Send>> {
    let (done_tx, done_rx) = oneshot::channel();
    let submitted = self.op_tx.send(WatcherOp::Close { done: done_tx }).is_ok();

    Box::pin(async move {
      if !submitted {
        return Ok(());
      }
      match done_rx.await {
        Ok(result) => result,
        Err(_) => Err(rspack_error::error!(
          "The watcher stopped before close completed"
        )),
      }
    })
  }

  pub fn trigger_event(&self, path: &InternedPath, kind: FsEventKind) {
    let trigger = self.trigger.lock().expect("should lock trigger").clone();
    if let Some(trigger) = trigger {
      trigger.on_event(path, kind);
    }
  }

  /// Pauses the file system watcher, stopping the execution of the event loop.
  pub fn pause(&self) -> Result<()> {
    self.paused.store(true, Ordering::Relaxed);

    Ok(())
  }
}

fn spawn_owner_thread(mut inner: FsWatcherInner) -> mpsc::UnboundedSender<WatcherOp> {
  let (tx, mut rx) = mpsc::unbounded_channel::<WatcherOp>();

  let owner_loop = async move {
    let mut closed = false;
    while let Some(op) = rx.recv().await {
      match op {
        WatcherOp::Watch {
          event_aggregate_handler,
          done,
          ..
        } if closed => {
          event_aggregate_handler.on_error(rspack_error::error!("{WATCHER_UNAVAILABLE}"));
          drop(done);
        }
        WatcherOp::Watch {
          files,
          directories,
          missing,
          start_time,
          event_aggregate_handler,
          event_handler,
          done,
        } => {
          inner
            .watch(
              files,
              directories,
              missing,
              start_time,
              event_aggregate_handler,
              event_handler,
            )
            .await;
          let _ = done.send(());
        }
        WatcherOp::Close { done } if closed => {
          let _ = done.send(Ok(()));
        }
        WatcherOp::Close { done } => {
          let res = inner.close().await;
          let _ = done.send(res);
          closed = true;
        }
      }
    }
  };

  spawn_current_thread_runtime("rspack-fs-watcher", Box::pin(owner_loop));

  tx
}

impl FsWatcherInner {
  async fn watch(
    &mut self,
    files: (Vec<InternedPath>, Vec<InternedPath>),
    directories: (Vec<InternedPath>, Vec<InternedPath>),
    missing: (Vec<InternedPath>, Vec<InternedPath>),
    start_time: SystemTime,
    event_aggregate_handler: Box<dyn EventAggregateHandler + Send>,
    event_handler: Box<dyn EventHandler + Send>,
  ) {
    self.state.reset();

    if let Err(e) = self
      .wait_for_event(files, directories, missing, start_time)
      .await
    {
      event_aggregate_handler.on_error(e);
      return;
    };

    self
      .executor
      .wait_for_execute(event_aggregate_handler, event_handler)
      .await;
  }

  async fn close(&mut self) -> Result<()> {
    self.state.manager.close();
    self.disk_watcher.lock().expect("lock disk watcher").close();
    self.executor.close().await;
    self.trigger.lock().expect("should lock trigger").take();

    Ok(())
  }

  async fn wait_for_event(
    &mut self,
    files: (Vec<InternedPath>, Vec<InternedPath>),
    directories: (Vec<InternedPath>, Vec<InternedPath>),
    missing: (Vec<InternedPath>, Vec<InternedPath>),
    start_time: SystemTime,
  ) -> Result<()> {
    let delta = self
      .state
      .update_with_start_time(files, directories, missing, start_time, true)
      .await?;

    let explicit_patterns = self.analyzer.analyze(self.state.view());
    let watch_result = {
      let mut disk_watcher = self.disk_watcher.lock().expect("lock disk watcher");
      let nested_dirs = if USE_DIRECTORY_WATCHES {
        self.state.manager.active_nested_directories()
      } else {
        Vec::new()
      };
      let watch_patterns = merge_watch_patterns(explicit_patterns, nested_dirs);
      disk_watcher.watch(watch_patterns.into_iter())
    };
    if let Err(error) = watch_result {
      self.analyzer.invalidate_all();
      return Err(error);
    }

    let start_ms = system_time_to_millis(start_time);
    let trigger = self.trigger.lock().expect("should lock trigger").clone();

    if !delta.added_directories.is_empty() {
      let manager = &self.state.manager;
      let scanned = scan::scan_directory_tree(
        manager,
        delta.added_directories,
        true,
        false,
        Some(start_ms),
        scan::WatchDirsTarget::Disk(&self.disk_watcher),
      )
      .await;
      if let Some(trigger) = &trigger {
        for ev in scanned {
          trigger.on_scanned_event(&ev.path, ev.kind);
        }
      }
    }

    if !delta.deferred_prune.is_empty() {
      self.state.manager.prune_deferred(delta.deferred_prune);
    }

    if !delta.added_files.is_empty() || !delta.added_missing.is_empty() {
      let manager = Arc::clone(&self.state.manager);
      let added_files = delta.added_files;
      let added_missing = delta.added_missing;
      tokio::spawn(async move {
        let scanned =
          scan::scan_added_targets(&manager, added_files, added_missing, start_time).await;
        if let Some(trigger) = trigger {
          for ev in scanned {
            trigger.on_scanned_event(&ev.path, ev.kind);
          }
        }
      });
    }

    Ok(())
  }
}
