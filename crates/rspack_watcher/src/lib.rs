mod actor;
mod analyzer;
mod context_links;
mod directory_watcher;
mod event_source;
mod events;
mod executor;
#[cfg(feature = "graph_engine")]
#[allow(dead_code)]
mod graph;
mod ignored;
mod link_resolver;
mod paths;
mod scan;
mod subscriptions;
mod time;
mod watcher_manager;

#[cfg(feature = "testing")]
#[doc(hidden)]
pub mod testing;

use std::{
  future::Future,
  pin::Pin,
  sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
  },
  time::SystemTime,
};

use executor::{Aggregated, Executor};
use ignored::IgnoredMatcher;
pub use ignored::{FsWatcherIgnored, FsWatcherIgnoredItem, IgnoredFn};
use rspack_error::Result;
use rspack_paths::InternedPath;
use rspack_util::fx_hash::FxHashSet as HashSet;
use subscriptions::SubscriptionState;
use tokio::sync::{mpsc, oneshot};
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

impl FsEvent {
  pub(crate) fn new(path: InternedPath, kind: FsEventKind) -> Self {
    Self { path, kind }
  }
}

pub(crate) type EventBatch = Vec<FsEvent>;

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

pub(crate) const USE_DIRECTORY_WATCHES: bool =
  cfg!(not(any(target_os = "macos", target_os = "windows")));

#[inline(never)]
pub(crate) fn spawn_boxed(
  fut: Pin<Box<dyn Future<Output = ()> + Send>>,
) -> tokio::task::JoinHandle<()> {
  tokio::spawn(fut)
}

#[inline(never)]
async fn run_blocking_any(
  f: Box<dyn FnOnce() -> Box<dyn std::any::Any + Send> + Send + 'static>,
) -> Option<Box<dyn std::any::Any + Send>> {
  tokio::task::spawn_blocking(f).await.ok()
}

pub(crate) async fn run_blocking<T: Send + 'static>(
  f: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
  let boxed = run_blocking_any(Box::new(move || {
    Box::new(f()) as Box<dyn std::any::Any + Send>
  }))
  .await?;
  boxed.downcast::<T>().ok().map(|v| *v)
}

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
  actor_tx: mpsc::UnboundedSender<actor::ActorMsg>,
  actor_thread: Arc<Mutex<Option<std::thread::JoinHandle<()>>>>,
  /// Shared with the executor so `getInfo()` / `peek_aggregated()` / `take_aggregated()` run synchronously.
  aggregated: Aggregated,
  #[cfg(feature = "testing")]
  executor_trace: testing::ExecutorTrace,
}

impl FsWatcher {
  /// Creates a new [`FsWatcher`] instance with the specified options and ignored paths.
  pub fn new(options: FsWatcherOptions, ignored: FsWatcherIgnored) -> Self {
    let (resolved_tx, resolved_rx) = mpsc::unbounded_channel();
    let (actor_tx, actor_rx) = mpsc::unbounded_channel();
    let weak_actor_tx = actor::WeakActorTx::new(&actor_tx);

    let matcher = Arc::new(IgnoredMatcher::new(ignored));
    let manager = Arc::new(WatcherManager::new(matcher, options.follow_symlinks));
    let state = Arc::new(SubscriptionState::new(manager));

    let paused = Arc::new(AtomicBool::new(false));
    let executor = Executor::new(resolved_rx, options.aggregate_timeout, Arc::clone(&paused));
    let aggregated = executor.aggregated();
    #[cfg(feature = "testing")]
    let executor_trace = executor.trace();

    let handle = actor::spawn_actor_thread(
      &options,
      state,
      executor,
      weak_actor_tx,
      actor_rx,
      resolved_tx,
    );

    Self {
      paused,
      actor_tx,
      actor_thread: Arc::new(Mutex::new(Some(handle))),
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
    let (reply_tx, reply_rx) = actor::sync_oneshot();
    if self
      .actor_tx
      .send(actor::ActorMsg::CollectTimeInfo { reply: reply_tx })
      .is_err()
    {
      return (Vec::new(), Vec::new());
    }
    reply_rx.recv().unwrap_or_default()
  }

  /// How many directories index recorded paths (with their entries), and how
  /// many index registered ones, so tests can check they are reclaimed.
  #[doc(hidden)]
  pub fn index_sizes(&self) -> (usize, usize) {
    let (reply_tx, reply_rx) = actor::sync_oneshot();
    if self
      .actor_tx
      .send(actor::ActorMsg::IndexSizes { reply: reply_tx })
      .is_err()
    {
      return (0, 0);
    }
    reply_rx.recv().unwrap_or((0, 0))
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

    let send_result = self
      .actor_tx
      .send(actor::ActorMsg::Watch(Box::new(actor::WatchRequest {
        files: (files.0.collect(), files.1.collect()),
        directories: (directories.0.collect(), directories.1.collect()),
        missing: (missing.0.collect(), missing.1.collect()),
        start_time,
        event_aggregate_handler,
        event_handler,
        done: done_tx,
      })));
    if let Err(send_error) = send_result
      && let actor::ActorMsg::Watch(req) = send_error.0
    {
      req
        .event_aggregate_handler
        .on_error(rspack_error::error!("{WATCHER_UNAVAILABLE}"));
    }

    Box::pin(async move {
      let _ = done_rx.await;
    })
  }

  /// Closes the file system watcher, stopping all background tasks and releasing resources.
  pub fn close(&self) -> Pin<Box<dyn Future<Output = Result<()>> + Send>> {
    let (done_tx, done_rx) = oneshot::channel();
    let submitted = self
      .actor_tx
      .send(actor::ActorMsg::Close { done: done_tx })
      .is_ok();
    let actor_thread = Arc::clone(&self.actor_thread);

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
      let handle = actor_thread
        .lock()
        .expect("actor thread lock poisoned")
        .take();
      if let Some(handle) = handle
        && handle.thread().id() != std::thread::current().id()
      {
        if tokio::runtime::Handle::try_current().is_ok() {
          let _ = run_blocking(move || {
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
    let _ = self.actor_tx.send(actor::ActorMsg::TriggerInjected {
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
