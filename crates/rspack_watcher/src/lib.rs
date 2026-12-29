mod event_source;
mod executor;
#[allow(dead_code)]
mod graph;
mod ignored;
#[allow(dead_code)]
mod link_resolver;
mod paths;
mod scan;
mod time;

#[cfg(feature = "testing")]
#[doc(hidden)]
pub mod testing;

use std::{
  future::Future,
  pin::Pin,
  sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
  },
  time::SystemTime,
};

use executor::{Aggregated, Executor};
use graph::messages::EngineMsg;
use ignored::IgnoredMatcher;
pub use ignored::{FsWatcherIgnored, FsWatcherIgnoredItem, IgnoredFn};
use rspack_error::Result;
use rspack_paths::InternedPath;
use rspack_util::fx_hash::FxHashSet as HashSet;
use tokio::sync::{mpsc, oneshot};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RawEventKind {
  Change,
  Remove,
  Create,
  ContextRemove,
}

impl From<FsEventKind> for RawEventKind {
  fn from(kind: FsEventKind) -> Self {
    match kind {
      FsEventKind::Change => Self::Change,
      FsEventKind::Remove => Self::Remove,
      FsEventKind::Create => Self::Create,
    }
  }
}

impl RawEventKind {
  #[cfg(feature = "testing")]
  pub(crate) fn as_fs_event_kind(self) -> Option<FsEventKind> {
    match self {
      Self::Change => Some(FsEventKind::Change),
      Self::Remove => Some(FsEventKind::Remove),
      Self::Create => Some(FsEventKind::Create),
      Self::ContextRemove => None,
    }
  }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RawEvent {
  pub path: InternedPath,
  pub kind: RawEventKind,
}

pub(crate) type EventBatch = Vec<FsEvent>;
pub(crate) type RawEventList = Vec<RawEvent>;

pub(crate) struct ResolvedEvents {
  pub dependencies: EventBatch,
  pub raw: RawEventList,
  pub recovered: EventBatch,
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

pub(crate) fn spawn_boxed(
  fut: Pin<Box<dyn Future<Output = ()> + Send>>,
) -> tokio::task::JoinHandle<()> {
  tokio::spawn(fut)
}

#[cfg(feature = "testing")]
#[inline(never)]
pub(crate) fn spawn_current_thread_runtime(
  name: &str,
  fut: Pin<Box<dyn Future<Output = ()> + Send>>,
  after_runtime_drop: Option<Box<dyn FnOnce() + Send>>,
) -> std::thread::JoinHandle<()> {
  std::thread::Builder::new()
    .name(name.to_string())
    .spawn(move || {
      let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(8)
        .enable_all()
        .build()
        .expect("create watcher runtime");

      runtime.block_on(fut);
      drop(runtime);
      if let Some(after) = after_runtime_drop {
        after();
      }
    })
    .expect("spawn watcher thread")
}

pub struct FsWatcher {
  paused: Arc<AtomicBool>,
  engine_tx: mpsc::UnboundedSender<EngineMsg>,
  closed: tokio::sync::watch::Receiver<bool>,
  actor_thread: Arc<std::sync::Mutex<Option<std::thread::JoinHandle<()>>>>,
  /// Shared with the executor so `getInfo()` / `peek_aggregated()` can drain synchronously.
  aggregated: Aggregated,
  #[cfg(feature = "testing")]
  executor_trace: testing::ExecutorTrace,
}

impl FsWatcher {
  /// Creates a new [`FsWatcher`] instance with the specified options and ignored paths.
  pub fn new(options: FsWatcherOptions, ignored: FsWatcherIgnored) -> Self {
    Self::build_with_thread(
      &options,
      ignored,
      |matcher, executor, engine_tx, engine_rx, resolved_tx, closed_tx| {
        graph::actor::spawn_engine_thread(
          &options,
          matcher,
          executor,
          engine_tx,
          engine_rx,
          resolved_tx,
          closed_tx,
        )
      },
    )
  }

  fn build_with_thread(
    options: &FsWatcherOptions,
    ignored: FsWatcherIgnored,
    spawn: impl FnOnce(
      Arc<IgnoredMatcher>,
      Executor,
      graph::messages::WeakEngineTx,
      mpsc::UnboundedReceiver<EngineMsg>,
      mpsc::UnboundedSender<ResolvedEvents>,
      tokio::sync::watch::Sender<bool>,
    ) -> std::thread::JoinHandle<()>,
  ) -> Self {
    let (resolved_tx, resolved_rx) = mpsc::unbounded_channel();
    let (engine_tx, engine_rx) = mpsc::unbounded_channel();
    let (closed_tx, closed_rx) = tokio::sync::watch::channel(false);

    let matcher = Arc::new(IgnoredMatcher::new(ignored));
    let paused = Arc::new(AtomicBool::new(false));
    let executor = Executor::new(resolved_rx, options.aggregate_timeout, Arc::clone(&paused));
    let aggregated = executor.aggregated();
    #[cfg(feature = "testing")]
    let executor_trace = executor.trace();

    let handle = spawn(
      matcher,
      executor,
      graph::messages::WeakEngineTx::new(&engine_tx),
      engine_rx,
      resolved_tx,
      closed_tx,
    );

    Self {
      paused,
      engine_tx,
      closed: closed_rx,
      actor_thread: Arc::new(std::sync::Mutex::new(Some(handle))),
      aggregated,
      #[cfg(feature = "testing")]
      executor_trace,
    }
  }

  #[cfg(feature = "testing")]
  pub(crate) fn new_with_event_source(
    options: FsWatcherOptions,
    ignored: FsWatcherIgnored,
    event_source: Box<dyn event_source::WatchEventSource>,
  ) -> Self {
    let follow_symlinks = options.follow_symlinks;
    Self::build_with_thread(
      &options,
      ignored,
      |matcher, executor, engine_tx, engine_rx, resolved_tx, closed_tx| {
        graph::actor::spawn_engine_thread_with_source(
          follow_symlinks,
          event_source,
          matcher,
          executor,
          engine_tx,
          engine_rx,
          resolved_tx,
          closed_tx,
        )
      },
    )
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
    let (reply_tx, reply_rx) = graph::messages::sync_reply();
    if self
      .engine_tx
      .send(EngineMsg::CollectTimeInfo { reply: reply_tx })
      .is_err()
    {
      return (Vec::new(), Vec::new());
    }
    reply_rx.recv().map_or_else(
      || (Vec::new(), Vec::new()),
      graph::messages::TimeInfoDraft::finalize,
    )
  }

  /// How many directories index recorded paths (with their entries), and how
  /// many index registered ones, so tests can check they are reclaimed.
  #[doc(hidden)]
  pub fn index_sizes(&self) -> (usize, usize) {
    let (reply_tx, reply_rx) = graph::messages::sync_reply();
    if self
      .engine_tx
      .send(EngineMsg::IndexSizes { reply: reply_tx })
      .is_err()
    {
      return (0, 0);
    }
    reply_rx.recv().unwrap_or((0, 0))
  }

  /// Starts the file system watcher.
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

    let send_result = self.engine_tx.send(EngineMsg::Watch {
      files: (files.0.collect(), files.1.collect()),
      directories: (directories.0.collect(), directories.1.collect()),
      missing: (missing.0.collect(), missing.1.collect()),
      start_time,
      aggregate_handler: event_aggregate_handler,
      event_handler,
      done: done_tx,
    });
    if let Err(send_error) = send_result
      && let EngineMsg::Watch {
        aggregate_handler, ..
      } = send_error.0
    {
      aggregate_handler.on_error(rspack_error::error!("{WATCHER_UNAVAILABLE}"));
    }

    Box::pin(async move {
      let _ = done_rx.await;
    })
  }

  /// Closes the file system watcher, stopping all background tasks and releasing resources.
  pub fn close(&self) -> Pin<Box<dyn Future<Output = Result<()>> + Send>> {
    let (done_tx, done_rx) = oneshot::channel();
    let submitted = self
      .engine_tx
      .send(EngineMsg::Close { done: done_tx })
      .is_ok();
    let actor_thread = Arc::clone(&self.actor_thread);
    let mut closed = self.closed.clone();

    Box::pin(async move {
      let result = if !submitted {
        Ok(())
      } else {
        match done_rx.await {
          Ok(result) => result,
          Err(_) => Err(rspack_error::error!(
            "The watcher stopped before close completed"
          )),
        }
      };
      let _ = closed.wait_for(|&done| done).await;
      let handle = actor_thread
        .lock()
        .expect("actor thread lock poisoned")
        .take();
      if let Some(handle) = handle
        && handle.thread().id() != std::thread::current().id()
      {
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
          let _ = rt
            .spawn_blocking(move || {
              let _ = handle.join();
            })
            .await;
        } else {
          let _ = handle.join();
        }
      }
      result
    })
  }

  pub fn trigger_event(&self, path: &InternedPath, kind: FsEventKind) {
    let _ = self.engine_tx.send(EngineMsg::TriggerInjected {
      path: path.clone(),
      kind,
    });
  }

  /// Pauses the file system watcher, stopping the execution of the event loop.
  pub fn pause(&self) -> Result<()> {
    self.paused.store(true, Ordering::Relaxed);

    Ok(())
  }
}
