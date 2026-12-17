mod analyzer;
mod context_links;
mod directory_links;
mod directory_watcher;
mod disk_watcher;
mod events;
mod executor;
mod ignored;
mod link_resolver;
mod paths;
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
use paths::{LogicalPath, TargetPathMap};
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

pub(crate) const SEPARATE_LINK_WATCHES: bool =
  cfg!(any(target_os = "macos", target_os = "windows"));

// On macOS, testing selects the non-recursive directory analyzer instead of the root analyzer.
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

fn merge_watch_patterns(
  explicit: Vec<WatchPattern>,
  nested_dirs: Vec<InternedPath>,
) -> impl Iterator<Item = WatchPattern> {
  explicit
    .into_iter()
    .chain(nested_dirs.into_iter().map(|path| WatchPattern {
      path,
      mode: notify::RecursiveMode::NonRecursive,
    }))
}

enum WatcherOp {
  RefreshFileLink {
    path: InternedPath,
    is_symlink: bool,
    done: oneshot::Sender<bool>,
  },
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
  state: Arc<SubscriptionState>,
  /// Shared with the executor for the same reason: `getInfo()` drains it.
  aggregated: Aggregated,
  #[cfg(feature = "testing")]
  executor_trace: testing::ExecutorTrace,
}

struct FsWatcherInner {
  pending_file_links: InternedPathMap<subscriptions::SubscriptionDelta>,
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

    let matcher = Arc::new(IgnoredMatcher::new(ignored));
    let (op_tx, op_rx) = mpsc::unbounded_channel();
    let mut manager = WatcherManager::new(matcher, options.follow_symlinks);
    manager.file_link_owner = options.follow_symlinks.then(|| op_tx.downgrade());
    let manager = Arc::new(manager);
    let state = Arc::new(SubscriptionState::new(Arc::clone(&manager)));
    let disk_watcher_cell =
      (USE_DIRECTORY_WATCHES || options.follow_symlinks).then(|| Arc::new(OnceLock::new()));
    let trigger = Arc::new(Trigger::new(manager, tx, disk_watcher_cell.clone()));
    let analyzer = Arc::clone(&trigger.analyzer);
    let disk_watcher = Arc::new(Mutex::new(DiskWatcher::new(
      options.follow_symlinks,
      options.poll_interval,
      trigger.clone(),
    )));
    if let Some(cell) = disk_watcher_cell {
      let _ = cell.set(Arc::downgrade(&disk_watcher));
    }
    let paused = Arc::new(AtomicBool::new(false));
    let executor = Executor::new(rx, options.aggregate_timeout, Arc::clone(&paused));
    let aggregated = executor.aggregated();
    #[cfg(feature = "testing")]
    let executor_trace = executor.trace();
    let trigger = Arc::new(Mutex::new(Some(trigger)));

    let inner = FsWatcherInner {
      pending_file_links: Default::default(),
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

fn spawn_owner_thread(mut inner: FsWatcherInner, mut rx: mpsc::UnboundedReceiver<WatcherOp>) {
  let owner_loop = async move {
    let mut closed = false;
    while let Some(op) = rx.recv().await {
      match op {
        WatcherOp::RefreshFileLink {
          path,
          is_symlink,
          done,
        } => {
          let changed = !closed && inner.refresh_file_link(path, is_symlink).await;
          let _ = done.send(changed);
        }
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
          let _ = done.send(inner.close().await);
          closed = true;
        }
      }
    }
  };

  spawn_current_thread_runtime("rspack-fs-watcher", Box::pin(owner_loop));
}

impl FsWatcherInner {
  async fn refresh_file_link(&mut self, path: InternedPath, is_symlink: bool) -> bool {
    let delta = match self.state.refresh_file_link(&path, is_symlink).await {
      Some(delta) => delta,
      None => {
        let Some(pending) = self.pending_file_links.remove(&path) else {
          return false;
        };
        self.state.reset();
        pending
      }
    };
    if let Err(error) = self.sync_disk_watcher() {
      self.pending_file_links.insert(path, delta);
      self.executor.report_error(error);
      return false;
    }
    self.dispatch_delta_followups(delta).await;
    true
  }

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

  async fn dispatch_delta_followups(&mut self, mut delta: subscriptions::SubscriptionDelta) {
    // A successful disk sync covers all subscriptions, including earlier failed refreshes.
    for (_, pending) in self.pending_file_links.drain() {
      delta.dangling_links.extend(pending.dangling_links);
      delta
        .dirs_to_scan
        .extend(pending.dirs_to_scan.into_iter().filter(|dir| {
          self
            .state
            .manager
            .get(dir)
            .is_some_and(|dw| dw.scan().needs_initial_scan())
        }));
    }
    let trigger = self.trigger.lock().expect("should lock trigger").clone();
    if let Some(trigger) = &trigger {
      for event in delta.attach_events {
        trigger.on_attached_event(event.dep.into_interned(), event.raw, event.kind);
      }
    }

    if !delta.dirs_to_scan.is_empty() {
      let manager = &self.state.manager;
      let watch_hook = (USE_DIRECTORY_WATCHES || manager.follow_symlinks)
        .then_some(self.disk_watcher.as_ref() as &dyn scan::DirWatchHook);
      let scanned = scan::scan_directory_tree(manager, delta.dirs_to_scan, true, watch_hook).await;
      if let Some(trigger) = &trigger {
        let mut dangling_links = TargetPathMap::<Vec<LogicalPath>>::default();
        for (target, link) in delta.dangling_links {
          dangling_links.entry(target).or_default().push(link);
        }
        for ev in scanned {
          if ev.kind == FsEventKind::Remove
            && let Some(links) = dangling_links.remove(&ev.path)
          {
            trigger.on_scanned_removal_after_retarget(&ev.path, links);
          } else {
            trigger.on_scanned_event(&ev.path, ev.kind);
          }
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

  fn sync_disk_watcher(&self) -> Result<()> {
    let explicit_patterns = self.analyzer.analyze(self.state.view());
    let watch_result = {
      let mut disk_watcher = self.disk_watcher.lock().expect("lock disk watcher");
      let nested_dirs = if USE_DIRECTORY_WATCHES {
        self.state.manager.active_nested_directories()
      } else {
        Vec::new()
      };
      let watch_patterns = merge_watch_patterns(explicit_patterns, nested_dirs);
      if self.state.manager.follow_symlinks {
        let result =
          disk_watcher.watch_with_external(watch_patterns, self.state.manager.links.watch_dirs());
        disk_watcher.sync_directory_links(&self.state.manager.directory_links);
        result
      } else {
        disk_watcher.watch(watch_patterns)
      }
    };
    if let Err(error) = watch_result {
      self.analyzer.invalidate_all();
      return Err(error);
    }

    Ok(())
  }
}
