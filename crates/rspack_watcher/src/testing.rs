//! Internal test support for the watcher.

use std::{
  sync::{Arc, Mutex},
  time::{Instant, SystemTime},
};

use notify::{Event, RecursiveMode};
use rspack_paths::{InternedPath, InternedPathMap};
use rspack_util::{fx_hash::FxHashSet, time::system_time_to_millis};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use crate::{
  FsEvent, FsEventKind, FsWatcher, ResolvedEvents, TimeInfoEntries,
  analyzer::{Analyzer, WatcherDirectoriesAnalyzer},
  event_source::{
    WatchEventSource,
    native::{NativeEventSource, translate_notify_event},
  },
  graph::{DirGraph, ExternalEntryKind, SubConsumer},
  paths::{LogicalPath, TargetRef, owner_path},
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
    let trigger = Arc::new(EventTrigger::new(manager, tx));
    Self {
      state,
      trigger,
      events,
    }
  }

  pub fn context_link_aliases(&self, target: &InternedPath) -> Vec<InternedPath> {
    self.state.manager.symlink_file_aliases(target)
  }

  /// Exercise recursive root replacement independently of directory analysis.
  pub fn recursive_root_watcher(
    &self,
  ) -> impl FnMut(InternedPath) -> rspack_error::Result<()> + use<> {
    let mut source = NativeEventSource::new(None, self.trigger.event_sink());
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
      .map(|event| event.raw.path)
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
    translate_notify_event(event, &|ev| self.trigger.on_os_event(ev));
  }

  pub fn on_scanned_change(&self, path: &InternedPath) {
    self
      .trigger
      .on_scanned_event(FsEvent::new(path.clone(), FsEventKind::Change), Vec::new());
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
      let mut dir_mtimes: InternedPathMap<Option<SystemTime>> = InternedPathMap::default();
      if start_ms > 0 {
        for dir in &added_dirs {
          let norm = normalize_dir_path(dir);
          dir_mtimes
            .entry(norm.clone())
            .or_insert_with(|| crate::time::disk_mtime(&norm));
        }
      }

      let mut initial_scan_dirs = Vec::new();
      let mut seen_initial_dirs = FxHashSet::default();
      let mut events = Vec::new();
      let mut nested_batches = Vec::new();

      {
        let mut graph = manager.lock_graph();
        for (path, kind) in added_files
          .into_iter()
          .map(|p| (p, ExternalEntryKind::File))
          .chain(
            added_missing
              .into_iter()
              .map(|p| (p, ExternalEntryKind::Missing)),
          )
        {
          if let Some(dir) = owner_path(&path)
            && let Some(dir_id) = graph.get_dir_id(&dir)
          {
            let logical = LogicalPath::new(path.clone());
            let existing_sub = graph.dirs[dir_id].entry_subs.get(&path).and_then(|list| {
              list.iter().copied().find(|&id| {
                graph.subs.get(id).is_some_and(|s| {
                  !s.closed
                    && matches!(
                      &s.consumer,
                      SubConsumer::ExternalEntry { kind: k, logical: l }
                      if *k == kind && l == &logical
                    )
                })
              })
            });
            if let Some(sub_id) = existing_sub {
              graph.subs[sub_id].start_time = start_ms;
            } else {
              graph.add_entry_sub(
                &dir,
                path.clone(),
                start_ms,
                SubConsumer::ExternalEntry {
                  kind,
                  logical: logical.clone(),
                },
              );
            }
            let DirGraph { dirs, subs, .. } = &*graph;
            let dw = &dirs[dir_id];
            if dw.scan().needs_initial_scan() {
              if seen_initial_dirs.insert(dir.clone()) {
                initial_scan_dirs.push(dir);
              }
            } else if let Some(ev_kind) =
              dw.check_target_on_attach(subs, &path, kind, &logical, start_ms.max(1))
            {
              events.push(FsEvent::new(logical.into_interned(), ev_kind));
            }
          }
        }

        for dir in added_dirs {
          let norm = normalize_dir_path(&dir);
          let norm_target = TargetRef::from_interned(&norm);
          let logical_dir = LogicalPath::new(dir);
          let parent_missing = graph.parent_has_missing_sub_for_logical(norm_target, &logical_dir);
          if let Some(dir_id) = graph.get_dir_id(&norm) {
            let existing_sub = graph.dirs[dir_id].self_subs.iter().copied().find(|&id| {
              graph.subs.get(id).is_some_and(|s| {
                !s.closed
                  && matches!(
                    &s.consumer,
                    SubConsumer::ExternalDir { logical } if logical == &logical_dir
                  )
              })
            });
            if let Some(sub_id) = existing_sub {
              graph.subs[sub_id].start_time = start_ms;
            } else {
              graph.add_dir_sub(
                &norm,
                start_ms,
                u32::MAX,
                SubConsumer::ExternalDir {
                  logical: logical_dir,
                },
                None,
              );
            }
            let dw = &mut graph.dirs[dir_id];
            if dw.scan().needs_initial_scan() {
              if seen_initial_dirs.insert(norm.clone()) {
                initial_scan_dirs.push(norm);
              }
            } else {
              let dir_mtime = dir_mtimes.get(&norm).copied().flatten();
              events.extend(dw.collect_directory_attach_events(
                start_ms.max(1),
                parent_missing,
                dir_mtime,
              ));
              let nested = dw.nested_child_dirs();
              if !nested.is_empty() {
                nested_batches.push((norm, nested));
              }
            }
          }
        }
      }

      for (norm, nested) in nested_batches {
        let (sub_dirs, sub_events) =
          manager.attach_existing_nested_subdirs(&norm, nested, start_ms);
        events.extend(sub_events);
        for sub in sub_dirs {
          if seen_initial_dirs.insert(sub.clone()) {
            initial_scan_dirs.push(sub);
          }
        }
      }

      for event in events {
        trigger.on_scanned_event(event, Vec::new());
      }

      if !initial_scan_dirs.is_empty() {
        let scanned = scan::scan_directory_tree(&manager, initial_scan_dirs, true, None).await;
        for ev in scanned {
          trigger.on_scanned_event(ev, Vec::new());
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
  graph::{DirNode, WatcherSubKind},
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
    let directory_watchers = state.manager.dir_count();
    (directory_watchers, state.index_sizes())
  })
  .unwrap_or((0, (0, 0)))
}

pub fn sub_count(watcher: &FsWatcher) -> usize {
  inspect_state(watcher, |state| state.manager.sub_count()).unwrap_or(0)
}

pub fn has_parent_guard(watcher: &FsWatcher, dir: &InternedPath) -> bool {
  let dir = dir.clone();
  inspect_state(watcher, move |state| state.manager.has_parent_guard(&dir)).unwrap_or(false)
}

pub fn context_index_len(watcher: &FsWatcher) -> usize {
  inspect_state(watcher, |state| state.context_index_len()).unwrap_or(0)
}

pub fn directory_watcher_has_no_files(watcher: &FsWatcher, dir: &InternedPath) -> bool {
  let dir = dir.clone();
  inspect_state(watcher, move |state| {
    state
      .manager
      .lock_graph()
      .get_dir(&dir)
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
    self.state.manager.is_absent_dir(dir)
  }

  pub fn has_parent_guard(&self, dir: &InternedPath) -> bool {
    self.state.manager.has_parent_guard(dir)
  }

  pub fn sub_count(&self) -> usize {
    self.state.manager.sub_count()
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
    (self.state.manager.dir_count(), self.state.index_sizes())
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
    let graph = self.state.manager.lock_graph();
    graph.get_dir(dir).map(|dw| DirectoryScanState {
      nested_watching: dw.nested_watching,
      has_explicit_directory_sub: dw.has_explicit_directory_sub(&graph.subs),
      parent_context: dw
        .parent_context_dir(&graph.subs)
        .and_then(|pid| graph.dirs.get(pid))
        .map(|p| p.path.clone()),
      scanning: dw.scan().is_scanning(),
      scan_again: dw.scan().has_scan_again(),
      initial_scan: dw.scan().is_initial(),
      scan_id: dw.scan().scan_id(),
      directories: dw.directories.keys().cloned().collect(),
      files: dw
        .files
        .iter()
        .filter(|(_, rec)| rec.time.is_some())
        .map(|(path, _)| path.clone())
        .collect(),
    })
  }
}
