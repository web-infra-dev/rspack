//! Internal test support for the watcher.

use std::{
  sync::{Arc, Mutex},
  time::{Instant, SystemTime},
};

use notify::{Event, RecursiveMode};
use rspack_paths::InternedPath;
use rspack_util::fx_hash::FxHashSet;
use tokio::sync::{
  mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
  oneshot,
};

use crate::{
  FsEvent, FsEventKind, FsWatcher, ResolvedEvents, TimeInfoEntries,
  actor::{ActorMsg, WeakActorTx, spawn_testing_actor_thread, sync_oneshot},
  event_source::{
    WatchEventSource,
    native::{NativeEventSource, translate_notify_event},
  },
  paths::LogicalPath,
  subscriptions::SubscriptionState,
};

/// Recorded under the aggregate-set lock to preserve acceptance and snapshot order.
#[derive(Debug)]
pub enum ExecutorEvent {
  Accepted {
    at: Instant,
    events: Vec<(String, FsEventKind)>,
  },
  Aggregated {
    at: Instant,
    changed_files: FxHashSet<String>,
    deleted_files: FxHashSet<String>,
  },
}

pub(crate) type ExecutorTrace = Arc<Mutex<Vec<ExecutorEvent>>>;

/// Read after closing the watcher to inspect its complete executor timeline.
pub fn take_executor_events(watcher: &FsWatcher) -> Vec<ExecutorEvent> {
  std::mem::take(
    &mut *watcher
      .executor_trace
      .lock()
      .expect("executor trace poisoned"),
  )
}

/// Capture the explicit dependencies now and finish collecting their context members later.
pub fn begin_time_info_snapshot(
  watcher: &FsWatcher,
) -> impl FnOnce() -> (TimeInfoEntries, TimeInfoEntries) + '_ {
  move || watcher.collect_time_info_entries()
}

fn into_pair(event: FsEvent) -> (InternedPath, FsEventKind) {
  (event.path, event.kind)
}

pub struct AnalyzedEvents {
  pub dependencies: Vec<(InternedPath, FsEventKind)>,
  pub raw: Vec<(InternedPath, FsEventKind)>,
  pub context_removal: Option<InternedPath>,
}

pub struct DirectoryAnalyzer {
  actor_tx: UnboundedSender<ActorMsg>,
  events: UnboundedReceiver<ResolvedEvents>,
}

impl Default for DirectoryAnalyzer {
  fn default() -> Self {
    Self::with_follow_symlinks(false)
  }
}

impl Drop for DirectoryAnalyzer {
  fn drop(&mut self) {
    let (done_tx, _done_rx) = oneshot::channel();
    let _ = self.actor_tx.send(ActorMsg::Close { done: done_tx });
  }
}

impl DirectoryAnalyzer {
  pub fn with_follow_symlinks(follow_symlinks: bool) -> Self {
    Self::with_options(crate::FsWatcherIgnored::None, follow_symlinks)
  }

  pub fn with_options(ignored: crate::FsWatcherIgnored, follow_symlinks: bool) -> Self {
    let matcher = Arc::new(crate::ignored::IgnoredMatcher::new(ignored));
    let manager = Arc::new(WatcherManager::new(matcher, follow_symlinks));
    let state = Arc::new(SubscriptionState::new(manager));
    let (actor_tx, actor_rx) = unbounded_channel();
    let (resolved_tx, events) = unbounded_channel();
    let weak_tx = WeakActorTx::new(&actor_tx);
    spawn_testing_actor_thread(state, weak_tx, actor_rx, resolved_tx);
    Self { actor_tx, events }
  }

  fn inspect<R: Send + 'static>(
    &self,
    f: impl FnOnce(&SubscriptionState) -> R + Send + 'static,
  ) -> R {
    let (tx, rx) = sync_oneshot();
    let _ = self.actor_tx.send(ActorMsg::Inspect(Box::new(move |state| {
      tx.send(f(state));
    })));
    rx.recv().expect("test analyzer actor active")
  }

  pub fn analyze(&self) -> Vec<(InternedPath, RecursiveMode)> {
    let (reply_tx, reply_rx) = sync_oneshot();
    let _ = self
      .actor_tx
      .send(ActorMsg::TestingAnalyze { reply: reply_tx });
    reply_rx.recv().unwrap_or_default()
  }

  pub fn invalidate_path(&self, path: &InternedPath) {
    let (reply_tx, reply_rx) = sync_oneshot();
    let _ = self.actor_tx.send(ActorMsg::TestingInvalidatePath {
      path: path.clone(),
      reply: reply_tx,
    });
    let _ = reply_rx.recv();
  }

  pub fn context_link_aliases(&self, target: &InternedPath) -> Vec<InternedPath> {
    let target = target.clone();
    self.inspect(move |state| state.manager.links.aliases(&target))
  }

  /// Exercise recursive root replacement independently of directory analysis.
  pub fn recursive_root_watcher(
    &self,
  ) -> impl FnMut(InternedPath) -> rspack_error::Result<()> + use<> {
    let weak_tx = WeakActorTx::new(&self.actor_tx);
    let sink = Arc::new(move |ev| {
      weak_tx.send(ActorMsg::Os(ev));
    });
    let mut source = NativeEventSource::new(None, sink);
    move |path| {
      source.sync_patterns(
        &mut std::iter::once(crate::WatchPattern {
          path,
          mode: RecursiveMode::Recursive,
        }),
        &Default::default(),
      )
    }
  }

  pub async fn update(
    &self,
    files: (Vec<InternedPath>, Vec<InternedPath>),
    contexts: (Vec<InternedPath>, Vec<InternedPath>),
    missing: (Vec<InternedPath>, Vec<InternedPath>),
  ) -> rspack_error::Result<()> {
    let (done_tx, done_rx) = oneshot::channel();
    let _ = self.actor_tx.send(ActorMsg::TestingUpdate {
      files,
      directories: contexts,
      missing,
      start_time: SystemTime::now(),
      scan_initial: false,
      done: done_tx,
    });
    let _ = done_rx.await;
    Ok(())
  }

  pub async fn register_and_scan_context(
    &self,
    context: InternedPath,
    start_time: SystemTime,
  ) -> rspack_error::Result<Vec<InternedPath>> {
    let (done_tx, done_rx) = oneshot::channel();
    let _ = self.actor_tx.send(ActorMsg::TestingUpdate {
      files: Default::default(),
      directories: (vec![context], vec![]),
      missing: Default::default(),
      start_time,
      scan_initial: true,
      done: done_tx,
    });
    Ok(done_rx.await.unwrap_or_default())
  }

  pub fn collect_time_info_entries(&self) -> (TimeInfoEntries, TimeInfoEntries) {
    let (reply_tx, reply_rx) = sync_oneshot();
    let _ = self
      .actor_tx
      .send(ActorMsg::CollectTimeInfo { reply: reply_tx });
    reply_rx.recv().unwrap_or_default()
  }

  pub fn on_native_event(&self, event: Event) {
    translate_notify_event(event, &|ev| {
      let _ = self.actor_tx.send(ActorMsg::Os(ev));
    });
  }

  pub fn on_scanned_change(&self, path: &InternedPath) {
    let _ = self
      .actor_tx
      .send(ActorMsg::TestingScannedChange { path: path.clone() });
  }

  pub fn scan(&self, start_time: SystemTime) {
    let _ = self.actor_tx.send(ActorMsg::TestingScan { start_time });
  }

  pub async fn next_events(&mut self) -> Vec<(InternedPath, FsEventKind)> {
    self.next_event_batch().await.dependencies
  }

  pub async fn next_event_batch(&mut self) -> AnalyzedEvents {
    let events = self
      .events
      .recv()
      .await
      .expect("event processor should remain active");
    AnalyzedEvents {
      dependencies: events.dependencies.into_iter().map(into_pair).collect(),
      raw: events
        .raw
        .into_iter()
        .chain(events.recovered)
        .map(into_pair)
        .collect(),
      context_removal: events.context_removal,
    }
  }
}

pub use crate::{
  directory_watcher::{DirectoryWatcher, WatcherSubKind},
  link_resolver::LinkResolver,
  paths::normalize_dir_path,
  watcher_manager::{ContextLookup, WatcherManager},
};
fn inspect_state<R: Send + 'static>(
  watcher: &FsWatcher,
  f: impl FnOnce(&SubscriptionState) -> R + Send + 'static,
) -> Option<R> {
  let (tx, rx) = crate::actor::sync_oneshot();
  watcher
    .actor_tx
    .send(crate::actor::ActorMsg::Inspect(Box::new(move |state| {
      tx.send(f(state));
    })))
    .ok()?;
  rx.recv()
}

pub fn watcher_counts(watcher: &FsWatcher) -> (usize, (usize, usize)) {
  inspect_state(watcher, |state| {
    let directory_watchers = state.manager.directories.len();
    (directory_watchers, state.index_sizes())
  })
  .unwrap_or((0, (0, 0)))
}

pub fn context_index_len(watcher: &FsWatcher) -> usize {
  inspect_state(watcher, |state| state.context_index_len()).unwrap_or(0)
}

pub fn directory_watcher_has_no_files(watcher: &FsWatcher, dir: &InternedPath) -> bool {
  let dir = dir.clone();
  inspect_state(watcher, move |state| {
    state
      .manager
      .get(&dir)
      .is_some_and(|directory_watcher| directory_watcher.files.is_empty())
  })
  .unwrap_or(false)
}

pub struct ScanDelta {
  pub added_files: Vec<InternedPath>,
  pub added_directories: Vec<InternedPath>,
  pub added_missing: Vec<InternedPath>,
  pub dirs_to_scan: Vec<InternedPath>,
  pub attach_events: Vec<(InternedPath, FsEventKind)>,
}

pub struct DirectoryScanState {
  pub nested_watching: bool,
  pub has_explicit_directory_sub: bool,
  pub parent_context: Option<InternedPath>,
  pub scanning: bool,
  pub scan_again: bool,
  pub initial_scan: bool,
  pub scan_id: u64,
  pub directories: Vec<InternedPath>,
  pub files: Vec<InternedPath>,
}

#[derive(Default)]
pub struct WatchOrderRecorder {
  watched: Mutex<Vec<InternedPath>>,
}

impl WatchOrderRecorder {
  pub fn watched_dirs(&self) -> Vec<InternedPath> {
    self
      .watched
      .lock()
      .expect("watch recorder poisoned")
      .clone()
  }
}

impl crate::scan::DirWatchHook for WatchOrderRecorder {
  fn watch_external(&self, dirs: &[InternedPath]) {
    self.watch_dirs(dirs);
  }
  fn watch_dirs(&self, dirs: &[InternedPath]) {
    self
      .watched
      .lock()
      .expect("watch recorder poisoned")
      .extend(dirs.iter().cloned());
  }
}

pub struct ScanHarness {
  state: crate::subscriptions::SubscriptionState,
}

impl ScanHarness {
  pub fn new(ignored: crate::FsWatcherIgnored, follow_symlinks: bool) -> Self {
    let matcher = Arc::new(crate::ignored::IgnoredMatcher::new(ignored));
    let manager = Arc::new(WatcherManager::new(matcher, follow_symlinks));
    Self {
      state: crate::subscriptions::SubscriptionState::new(manager),
    }
  }

  pub async fn update(
    &self,
    files: (Vec<InternedPath>, Vec<InternedPath>),
    directories: (Vec<InternedPath>, Vec<InternedPath>),
    missing: (Vec<InternedPath>, Vec<InternedPath>),
    start_time: SystemTime,
  ) -> rspack_error::Result<ScanDelta> {
    let delta = self
      .state
      .update_with_start_time(files, directories, missing, start_time)
      .await?;
    Ok(ScanDelta {
      added_files: delta
        .added_files
        .into_iter()
        .map(LogicalPath::into_interned)
        .collect(),
      added_directories: delta
        .added_directories
        .into_iter()
        .map(LogicalPath::into_interned)
        .collect(),
      added_missing: delta
        .added_missing
        .into_iter()
        .map(LogicalPath::into_interned)
        .collect(),
      dirs_to_scan: delta.dirs_to_scan,
      attach_events: delta
        .attach_events
        .into_iter()
        .map(|event| into_pair(event.raw))
        .collect(),
    })
  }

  pub async fn scan_directory(
    &self,
    dir: &InternedPath,
    initial: bool,
  ) -> (Vec<(InternedPath, FsEventKind)>, Vec<InternedPath>) {
    let (events, child_dirs) =
      crate::scan::scan_directory(&self.state.manager, dir, initial, &[]).await;
    (events.into_iter().map(into_pair).collect(), child_dirs)
  }

  pub fn is_absent_dir(&self, dir: &InternedPath) -> bool {
    self
      .state
      .manager
      .absent_dws
      .contains(&normalize_dir_path(dir))
  }

  pub fn close(&self) {
    self.state.manager.close();
  }

  pub async fn scan_directory_tree(
    &self,
    roots: Vec<InternedPath>,
    initial: bool,
    watch_recorder: Option<&WatchOrderRecorder>,
  ) -> Vec<(InternedPath, FsEventKind)> {
    let hook = watch_recorder.map(|rec| rec as &dyn crate::scan::DirWatchHook);
    crate::scan::scan_directory_tree(&self.state.manager, roots, initial, hook)
      .await
      .into_iter()
      .map(into_pair)
      .collect()
  }

  pub fn collect_time_info_entries(&self) -> (TimeInfoEntries, TimeInfoEntries) {
    self.state.manager.collect_time_info_entries()
  }

  pub fn watcher_counts(&self) -> (usize, (usize, usize)) {
    (
      self.state.manager.directories.len(),
      self.state.index_sizes(),
    )
  }

  pub fn reset(&self) {
    self.state.reset();
  }

  pub fn record_discovered_directory(
    &self,
    dir: &InternedPath,
    birthtime: SystemTime,
    mtime: Option<SystemTime>,
    initial: bool,
  ) -> bool {
    self
      .state
      .manager
      .record_discovered_directory(dir, birthtime, mtime, initial)
  }

  pub fn directory_state(&self, dir: &InternedPath) -> Option<DirectoryScanState> {
    self.state.manager.get(dir).map(|dw| DirectoryScanState {
      nested_watching: dw.nested_watching,
      has_explicit_directory_sub: dw.has_explicit_directory_sub(),
      parent_context: dw.parent_context.clone(),
      scanning: dw.scan().is_scanning(),
      scan_again: dw.scan().has_scan_again(),
      initial_scan: dw.scan().is_initial(),
      scan_id: dw.scan().scan_id(),
      directories: dw.directories.iter().cloned().collect(),
      files: dw
        .files
        .iter()
        .filter(|(_, rec)| rec.time.is_some())
        .map(|(path, _)| path.clone())
        .collect(),
    })
  }
}
