mod analyzer;
mod directory_watcher;
mod disk_watcher;
mod events;
mod executor;
mod ignored;
mod link_resolver;
mod paths;
mod router;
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
  pin::Pin,
  sync::{
    Arc, Mutex, Weak,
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
use rspack_paths::{InternedPath, InternedPathMap};
use rspack_util::fx_hash::FxHashSet as HashSet;
use subscriptions::SubscriptionState;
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
  pub raw: EventBatch,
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

pub(crate) const USE_DIRECTORY_WATCHES: bool = cfg!(all(
  not(target_os = "windows"),
  any(feature = "testing", not(target_os = "macos"))
));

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

/// Platform-independent OS watch request for an external symlink target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SymlinkWatchTarget {
  /// Parent directory of an external file symlink target (always `NonRecursive`).
  FileOwner(InternedPath),
  /// Nearest existing ancestor of an unresolved (dangling) external symlink
  /// target (always `NonRecursive` so we never recursively watch `/` or `/tmp`).
  DanglingAncestor(InternedPath),
  /// External directory symlink target (needs `Recursive` on recursive-root
  /// platforms; on `USE_DIRECTORY_WATCHES` platforms, per-directory watches are
  /// armed by `DirWatchHook::watch_dirs`).
  Directory(InternedPath),
}

impl SymlinkWatchTarget {
  pub(crate) fn into_watch_pattern(self) -> Option<WatchPattern> {
    match self {
      Self::FileOwner(path) | Self::DanglingAncestor(path) => Some(WatchPattern {
        path,
        mode: notify::RecursiveMode::NonRecursive,
      }),
      Self::Directory(path) => (!USE_DIRECTORY_WATCHES).then_some(WatchPattern {
        path,
        mode: notify::RecursiveMode::Recursive,
      }),
    }
  }

  pub(crate) fn to_watch_pattern(&self) -> Option<WatchPattern> {
    match self {
      Self::FileOwner(path) | Self::DanglingAncestor(path) => Some(WatchPattern {
        path: path.clone(),
        mode: notify::RecursiveMode::NonRecursive,
      }),
      Self::Directory(path) => (!USE_DIRECTORY_WATCHES).then(|| WatchPattern {
        path: path.clone(),
        mode: notify::RecursiveMode::Recursive,
      }),
    }
  }
}

#[inline(never)]
fn merge_watch_patterns(
  explicit: Vec<WatchPattern>,
  nested_dirs: Vec<InternedPath>,
  symlink_targets: Vec<SymlinkWatchTarget>,
) -> Vec<WatchPattern> {
  let symlink_patterns: Vec<WatchPattern> = symlink_targets
    .into_iter()
    .filter_map(SymlinkWatchTarget::into_watch_pattern)
    .collect();
  let mut by_path: InternedPathMap<notify::RecursiveMode> =
    InternedPathMap::with_capacity_and_hasher(
      explicit.len() + nested_dirs.len() + symlink_patterns.len(),
      Default::default(),
    );
  let insert_pattern = |map: &mut InternedPathMap<notify::RecursiveMode>, pattern: WatchPattern| {
    let key = watcher_manager::normalize_dir_path(&pattern.path);
    map
      .entry(key)
      .and_modify(|mode| {
        if pattern.mode == notify::RecursiveMode::Recursive {
          *mode = notify::RecursiveMode::Recursive;
        }
      })
      .or_insert(pattern.mode);
  };
  for pattern in explicit {
    insert_pattern(&mut by_path, pattern);
  }
  for path in nested_dirs {
    let key = watcher_manager::normalize_dir_path(&path);
    by_path
      .entry(key)
      .or_insert(notify::RecursiveMode::NonRecursive);
  }
  if !USE_DIRECTORY_WATCHES && !symlink_patterns.is_empty() {
    // On recursive-root platforms (macOS/Windows), explicit patterns hold at
    // most one common root; skip external symlink targets already covered by it
    // to avoid registering duplicate FSEvents/RDCW streams.
    // On Linux (`USE_DIRECTORY_WATCHES`), `notify` runs with
    // `follow_symlinks(false)`, so nested symlinked subdirectories under a
    // recursive watch MUST keep their explicit watches (and scanning all
    // recursive roots would also be O(N^2) on large batches).
    let recursive_roots: Vec<InternedPath> = by_path
      .iter()
      .filter_map(|(path, mode)| {
        (*mode == notify::RecursiveMode::Recursive).then_some(path.clone())
      })
      .collect();
    for pattern in symlink_patterns {
      let key = watcher_manager::normalize_dir_path(&pattern.path);
      if recursive_roots
        .iter()
        .any(|root| root != &key && key.starts_with(root))
      {
        continue;
      }
      insert_pattern(
        &mut by_path,
        WatchPattern {
          path: key,
          mode: pattern.mode,
        },
      );
    }
  } else {
    for pattern in symlink_patterns {
      insert_pattern(&mut by_path, pattern);
    }
  }
  by_path
    .into_iter()
    .map(|(path, mode)| WatchPattern { path, mode })
    .collect()
}

pub(crate) enum WatcherOp {
  Watch {
    files: (Vec<InternedPath>, Vec<InternedPath>),
    directories: (Vec<InternedPath>, Vec<InternedPath>),
    missing: (Vec<InternedPath>, Vec<InternedPath>),
    start_time: SystemTime,
    event_aggregate_handler: Box<dyn EventAggregateHandler + Send>,
    event_handler: Box<dyn EventHandler + Send>,
    done: oneshot::Sender<()>,
  },
  RefreshSymlinks {
    path: InternedPath,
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
  state: Arc<SubscriptionState>,
  /// Shared with the executor for the same reason: `getInfo()` drains it.
  aggregated: Aggregated,
  #[cfg(feature = "testing")]
  executor_trace: testing::ExecutorTrace,
}

struct FsWatcherInner {
  state: Arc<SubscriptionState>,
  disk_watcher: Arc<Mutex<DiskWatcher>>,
  executor: Executor,
  analyzer: Arc<RecommendedAnalyzer>,
  trigger: Arc<Mutex<Option<Arc<Trigger>>>>,
}

impl FsWatcher {
  /// Creates a new [`FsWatcher`] instance with the specified options and ignored paths.
  pub fn new(options: FsWatcherOptions, ignored: FsWatcherIgnored) -> Self {
    let (tx, rx) = mpsc::unbounded_channel();
    let (op_tx, op_rx) = mpsc::unbounded_channel::<WatcherOp>();

    let matcher = Arc::new(IgnoredMatcher::new(ignored));
    let manager = Arc::new(WatcherManager::new(matcher, options.follow_symlinks));
    let state = Arc::new(SubscriptionState::new(Arc::clone(&manager)));
    let (trigger, trigger_processor) = Trigger::channel();
    let trigger = Arc::new(trigger);
    let analyzer = Arc::clone(&trigger.analyzer);
    let disk_watcher = Arc::new(Mutex::new(DiskWatcher::new(
      options.poll_interval,
      trigger.clone(),
    )));
    let watch_hook: Weak<dyn scan::DirWatchHook> = Arc::downgrade(&disk_watcher) as _;
    let symlink_refresh = options
      .follow_symlinks
      .then(|| (Arc::clone(&state), op_tx.downgrade()));
    trigger_processor.spawn(Arc::clone(&manager), tx, Some(watch_hook), symlink_refresh);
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

    spawn_owner_thread(inner, op_rx);

    Self {
      paused,
      trigger,
      op_tx,
      state,
      aggregated,
      #[cfg(feature = "testing")]
      executor_trace,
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
    self.state.manager.collect_time_info_entries()
  }

  /// How many directories index recorded paths (with their entries), and how
  /// many index registered ones, so tests can check they are reclaimed.
  #[doc(hidden)]
  pub fn index_sizes(&self) -> (usize, usize) {
    self.state.index_sizes()
  }

  #[cfg(feature = "testing")]
  pub fn dangling_symlink_count(&self) -> usize {
    self.state.manager.dangling_symlink_count()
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
      if let Some(resolved) = self.state.resolve_injected_event_path(path) {
        trigger.on_event(&resolved, kind);
      } else {
        trigger.on_event(path, kind);
      }
    }
  }

  /// Pauses the file system watcher, stopping the execution of the event loop.
  pub fn pause(&self) -> Result<()> {
    self.paused.store(true, Ordering::Relaxed);

    Ok(())
  }
}

fn spawn_owner_thread(mut inner: FsWatcherInner, mut rx: mpsc::UnboundedReceiver<WatcherOp>) {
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
        WatcherOp::RefreshSymlinks { done, .. } if closed => {
          drop(done);
        }
        WatcherOp::RefreshSymlinks { path, done } => {
          inner.refresh_symlinks(path).await;
          let _ = done.send(());
        }
        WatcherOp::Close { done } if closed => {
          let _ = done.send(Ok(()));
        }
        WatcherOp::Close { done } => {
          let _ = done.send(inner.close().await);
          closed = true;
        }
      }
    }
  };

  spawn_current_thread_runtime("rspack-fs-watcher", Box::pin(owner_loop));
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

    let delta = match self
      .prepare_watch(files, directories, missing, start_time)
      .await
    {
      Ok(delta) => delta,
      Err(e) => {
        event_aggregate_handler.on_error(e);
        return;
      }
    };

    self
      .executor
      .wait_for_execute(event_aggregate_handler, event_handler)
      .await;

    self.dispatch_delta_followups(delta).await;
  }

  async fn refresh_symlinks(&mut self, changed_path: InternedPath) {
    self.state.reset();
    let Some(delta) = self
      .state
      .refresh_symlinks_for_path(&changed_path, SystemTime::now())
      .await
    else {
      return;
    };
    if let Err(error) = self.sync_disk_watcher() {
      tracing::warn!(
        target: "rspack_watcher::disk_watcher",
        path = ?changed_path,
        "failed to sync disk watcher after symlink refresh: {error:?}",
      );
    }
    self.dispatch_delta_followups(delta).await;
  }

  async fn dispatch_delta_followups(&self, delta: subscriptions::SubscriptionDelta) {
    let trigger = self.trigger.lock().expect("should lock trigger").clone();
    if let Some(trigger) = &trigger {
      for event in delta.attach_events {
        trigger.on_attached_event(event.dep.into_interned(), event.raw, event.kind);
      }
    }

    if !delta.dirs_to_scan.is_empty() {
      let manager = &self.state.manager;
      let watch_hook = Some(self.disk_watcher.as_ref() as &dyn scan::DirWatchHook);
      let scanned = scan::scan_directory_tree(manager, delta.dirs_to_scan, true, watch_hook).await;
      if let Some(trigger) = &trigger {
        for ev in scanned {
          trigger.on_scanned_event(&ev.path, ev.kind);
        }
      }
    }

    if !delta.deferred_prune.is_empty() {
      self.state.manager.prune_deferred(delta.deferred_prune);
    }
  }

  async fn close(&mut self) -> Result<()> {
    self.state.manager.close();
    self.disk_watcher.lock().expect("lock disk watcher").close();
    self.executor.close().await;
    self.trigger.lock().expect("should lock trigger").take();

    Ok(())
  }

  async fn prepare_watch(
    &mut self,
    files: (Vec<InternedPath>, Vec<InternedPath>),
    directories: (Vec<InternedPath>, Vec<InternedPath>),
    missing: (Vec<InternedPath>, Vec<InternedPath>),
    start_time: SystemTime,
  ) -> Result<subscriptions::SubscriptionDelta> {
    let delta = self
      .state
      .update_with_start_time(files, directories, missing, start_time)
      .await?;

    self.sync_disk_watcher()?;
    Ok(delta)
  }

  fn sync_disk_watcher(&mut self) -> Result<()> {
    let explicit_patterns = self.analyzer.analyze(self.state.view());
    let watch_result = {
      let mut disk_watcher = self.disk_watcher.lock().expect("lock disk watcher");
      let nested_dirs = if USE_DIRECTORY_WATCHES {
        self.state.manager.active_nested_directories()
      } else {
        Vec::new()
      };
      let symlink_targets = self.state.manager.external_symlink_watch_targets();
      let watch_patterns = merge_watch_patterns(explicit_patterns, nested_dirs, symlink_targets);
      disk_watcher.watch(watch_patterns.into_iter())
    };
    if let Err(error) = watch_result {
      self.analyzer.invalidate_all();
      return Err(error);
    }
    Ok(())
  }
}
