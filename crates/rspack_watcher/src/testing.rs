//! Internal test support for the watcher.

use std::{
  sync::{Arc, Mutex},
  time::{Instant, SystemTime},
};

use notify::{Event, RecursiveMode};
use rspack_paths::InternedPath;
use rspack_util::{fx_hash::FxHashSet, time::system_time_to_millis};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use crate::{
  FsEventKind, FsWatcher, ResolvedEvents, TimeInfoEntries,
  analyzer::{Analyzer, WatcherDirectoriesAnalyzer},
  disk_watcher::handle_event,
  paths::{LogicalPath, TargetRef},
  scan,
  subscriptions::SubscriptionState,
  trigger::EventTrigger,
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
  let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
  let draft = if watcher
    .engine_tx
    .send(crate::graph::messages::EngineMsg::CollectTimeInfo { reply: reply_tx })
    .is_ok()
  {
    reply_rx.recv().ok()
  } else {
    None
  };
  move || match draft {
    Some(draft) => draft.finalize(),
    None => (Vec::new(), Vec::new()),
  }
}

pub struct AnalyzedEvents {
  pub dependencies: Vec<(InternedPath, FsEventKind)>,
  pub raw: Vec<(InternedPath, FsEventKind)>,
  pub context_removal: Option<InternedPath>,
}

pub struct DirectoryAnalyzer {
  state: Arc<SubscriptionState>,
  trigger: Arc<EventTrigger<WatcherDirectoriesAnalyzer>>,
  events: UnboundedReceiver<ResolvedEvents>,
}

impl Default for DirectoryAnalyzer {
  fn default() -> Self {
    Self::with_follow_symlinks(false)
  }
}

impl DirectoryAnalyzer {
  pub fn with_follow_symlinks(follow_symlinks: bool) -> Self {
    Self::with_options(crate::FsWatcherIgnored::None, follow_symlinks)
  }

  pub fn with_options(ignored: crate::FsWatcherIgnored, follow_symlinks: bool) -> Self {
    let matcher = Arc::new(crate::ignored::IgnoredMatcher::new(ignored));
    let manager = Arc::new(WatcherManager::new(matcher, follow_symlinks));
    let state = Arc::new(SubscriptionState::new(Arc::clone(&manager)));
    let (tx, events) = unbounded_channel();
    let trigger = Arc::new(EventTrigger::new(manager, tx, None));
    Self {
      state,
      trigger,
      events,
    }
  }

  pub fn context_link_aliases(&self, target: &InternedPath) -> Vec<InternedPath> {
    self.state.manager.links.aliases(target)
  }

  /// Exercise recursive root replacement independently of directory analysis.
  pub fn recursive_root_watcher(
    &self,
  ) -> impl FnMut(InternedPath) -> rspack_error::Result<()> + use<> {
    let mut disk = crate::disk_watcher::DiskWatcher::new(true, None, Arc::clone(&self.trigger));
    move |path| {
      disk.watch(std::iter::once(crate::WatchPattern {
        path,
        mode: RecursiveMode::Recursive,
      }))
    }
  }

  pub async fn update(
    &self,
    files: (Vec<InternedPath>, Vec<InternedPath>),
    contexts: (Vec<InternedPath>, Vec<InternedPath>),
    missing: (Vec<InternedPath>, Vec<InternedPath>),
  ) -> rspack_error::Result<()> {
    self.state.reset();
    self
      .state
      .update_with_start_time(files, contexts, missing, SystemTime::now())
      .await?;
    Ok(())
  }

  pub async fn register_and_scan_context(
    &self,
    context: InternedPath,
    start_time: SystemTime,
  ) -> rspack_error::Result<Vec<InternedPath>> {
    self.state.reset();
    let delta = self
      .state
      .update_with_start_time(
        Default::default(),
        (vec![context], vec![]),
        Default::default(),
        start_time,
      )
      .await?;
    let mut changed: Vec<InternedPath> = delta
      .attach_events
      .into_iter()
      .map(|event| event.raw)
      .collect();
    let scanned =
      scan::scan_directory_tree(&self.state.manager, delta.dirs_to_scan, true, None).await;
    changed.extend(scanned.into_iter().map(|event| event.path));
    Ok(changed)
  }

  pub fn collect_time_info_entries(&self) -> (TimeInfoEntries, TimeInfoEntries) {
    self.state.manager.collect_time_info_entries()
  }

  pub fn analyze(&self) -> Vec<(InternedPath, RecursiveMode)> {
    self
      .trigger
      .analyzer
      .analyze(self.state.view())
      .into_iter()
      .map(|pattern| (pattern.path, pattern.mode))
      .collect()
  }

  pub fn invalidate_path(&self, path: &InternedPath) {
    self.trigger.analyzer.invalidate_path(path);
  }

  pub fn on_native_event(&self, event: Event) {
    handle_event(event, self.trigger.as_ref());
  }

  pub fn on_scanned_change(&self, path: &InternedPath) {
    self.trigger.on_scanned_event(path, FsEventKind::Change);
  }

  pub fn scan(&self, start_time: SystemTime) {
    let view = self.state.view();
    let added_files: Vec<_> = view.files().1.iter().map(|p| p.clone()).collect();
    let added_dirs: Vec<_> = view.directories().1.iter().map(|p| p.clone()).collect();
    let added_missing: Vec<_> = view.missing().1.iter().map(|p| p.clone()).collect();
    let manager = Arc::clone(&self.state.manager);
    let trigger = Arc::clone(&self.trigger);
    let start_ms = system_time_to_millis(start_time);

    tokio::spawn(async move {
      let mut initial_scan_dirs = Vec::new();
      let mut seen_initial_dirs = FxHashSet::default();
      let mut events = Vec::new();

      for (path, kind) in added_files
        .into_iter()
        .map(|p| (p, WatcherSubKind::File))
        .chain(
          added_missing
            .into_iter()
            .map(|p| (p, WatcherSubKind::Missing)),
        )
      {
        if let Some(dir) = DirectoryWatcher::owner(&path)
          && let Some(mut dw) = manager.directories.get_mut(&dir)
        {
          let logical = LogicalPath::new(path);
          let target = logical.as_direct_target();
          dw.entry_subscribers_mut()
            .add(target, kind, &logical, start_ms);
          if dw.scan().needs_initial_scan() {
            if seen_initial_dirs.insert(dir.clone()) {
              initial_scan_dirs.push(dir);
            }
          } else if let Some(ev_kind) =
            dw.check_target_on_attach(target, kind, &logical, start_ms.max(1))
          {
            events.push((logical.into_interned(), ev_kind));
          }
        }
      }

      for dir in added_dirs {
        let norm = normalize_dir_path(&dir);
        let norm_target = TargetRef::from_interned(&norm);
        let logical_dir = LogicalPath::new(dir);
        let parent_missing = manager.parent_has_missing_sub_for_logical(norm_target, &logical_dir);
        if let Some(mut dw) = manager.directories.get_mut(&norm) {
          dw.dir_subscribers_mut().add(&logical_dir, start_ms);
          if dw.scan().needs_initial_scan() {
            if seen_initial_dirs.insert(norm.clone()) {
              initial_scan_dirs.push(norm);
            }
          } else {
            let dir_mtime = (start_ms > 0)
              .then(|| crate::time::disk_mtime(&norm))
              .flatten();
            events.extend(dw.collect_directory_attach_events(
              start_ms.max(1),
              parent_missing,
              dir_mtime,
            ));
            let nested = dw.nested_child_dirs();
            drop(dw);
            if !nested.is_empty() {
              let (sub_dirs, sub_events) =
                manager.attach_existing_nested_subdirs(&norm, nested, start_ms);
              events.extend(sub_events);
              for sub in sub_dirs {
                if seen_initial_dirs.insert(sub.clone()) {
                  initial_scan_dirs.push(sub);
                }
              }
            }
          }
        }
      }

      for (path, kind) in events {
        trigger.on_scanned_event(&path, kind);
      }

      if !initial_scan_dirs.is_empty() {
        let scanned = scan::scan_directory_tree(&manager, initial_scan_dirs, true, None).await;
        for ev in scanned {
          trigger.on_scanned_event(&ev.path, ev.kind);
        }
      }
    });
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
    let into_pair = |event: crate::FsEvent| (event.path, event.kind);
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
  watcher_manager::{ContextLookup, WatcherManager, normalize_dir_path},
};
fn inspect_engine<R: Send + 'static>(
  watcher: &FsWatcher,
  f: impl FnOnce(&crate::graph::WatcherEngine) -> R + Send + 'static,
) -> Option<R> {
  let (tx, rx) = std::sync::mpsc::sync_channel(1);
  watcher
    .engine_tx
    .send(crate::graph::messages::EngineMsg::Inspect(Box::new(
      move |engine| {
        let _ = tx.send(f(engine));
      },
    )))
    .ok()?;
  rx.recv().ok()
}

pub fn watcher_counts(watcher: &FsWatcher) -> (usize, (usize, usize)) {
  inspect_engine(watcher, |engine| {
    let dir_count = engine.dirs.len();
    let files_sum = engine.dirs.values().map(|dw| dw.files.len()).sum();
    let logical_len =
      engine.logical_files.len() + engine.logical_dirs.len() + engine.logical_missing.len();
    (dir_count, (files_sum, logical_len))
  })
  .unwrap_or((0, (0, 0)))
}

pub fn context_index_len(watcher: &FsWatcher) -> usize {
  inspect_engine(watcher, |engine| {
    engine
      .dirs
      .values()
      .map(|dw| dw.files.len() + dw.directories.len())
      .sum()
  })
  .unwrap_or(0)
}

pub fn directory_watcher_has_no_files(watcher: &FsWatcher, dir: &InternedPath) -> bool {
  let norm = normalize_dir_path(dir);
  inspect_engine(watcher, move |engine| {
    engine
      .dir_by_path
      .get(&norm)
      .and_then(|id| engine.dirs.get(*id))
      .is_some_and(|dw| dw.files.is_empty())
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
        .map(|event| (event.raw, event.kind))
        .collect(),
    })
  }

  pub async fn scan_directory(
    &self,
    dir: &InternedPath,
    initial: bool,
  ) -> (Vec<(InternedPath, FsEventKind)>, Vec<InternedPath>) {
    let out = crate::scan::scan_directory(&self.state.manager, dir, initial, &[]).await;
    let events = out
      .events
      .into_iter()
      .map(|event| (event.path, event.kind))
      .collect();
    let child_dirs = out.child_dirs.into_iter().map(|child| child.dir).collect();
    (events, child_dirs)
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
      .map(|event| (event.path, event.kind))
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
