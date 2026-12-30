use std::{
  collections::VecDeque,
  sync::{Arc, Mutex},
  time::{Duration, SystemTime},
};

use notify::{Event, EventKind, RecursiveMode, Watcher, event::CreateKind};
use rspack_paths::InternedPath;
use rspack_util::{
  fx_hash::{FxHashMap, FxHashSet},
  time::{current_time, system_time_to_millis},
};
use tokio::sync::{
  mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
  oneshot,
};

use super::{
  AnalyzedEvents,
  analyzer_helpers::{
    collect_fresh_attach_notices, link_nested_external_dirs, recover_appeared_dirs,
    refresh_missing_and_recover, refresh_testing_dirs, snapshot_reported_states,
    trigger_folder_create_scan,
  },
};
use crate::{
  EventAggregateHandler, EventHandler, FsEventKind, ResolvedEvents, TimeInfoEntries,
  event_source::{FakeEventSource, OsEvent},
  graph::{
    ChangeKind, DirEvent, DirId, SubConsumer, SubId, WatcherEngine, actor::handle_runtime_msg,
    messages::EngineMsg,
  },
  ignored::IgnoredMatcher,
  paths::{normalize_dir_path, os_dir_path},
  scan::ScanMode,
  time::probe_directory,
};

#[derive(Clone)]
struct NoopAgg;
impl EventAggregateHandler for NoopAgg {
  fn on_event_handle(&self, _: FxHashSet<String>, _: FxHashSet<String>) {}
}

#[derive(Clone)]
struct NoopEv;
impl EventHandler for NoopEv {}

pub struct DirectoryAnalyzer {
  engine_tx: UnboundedSender<EngineMsg>,
  events: tokio::sync::Mutex<UnboundedReceiver<ResolvedEvents>>,
  reported_subs: Mutex<FxHashMap<SubId, Option<SystemTime>>>,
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
    let matcher = Arc::new(IgnoredMatcher::new(ignored));
    let (engine_tx, mut engine_rx) = unbounded_channel();
    let (resolved_tx, events) = unbounded_channel();
    let loop_tx = crate::graph::messages::WeakEngineTx::new(&engine_tx);

    let actor_loop = async move {
      let mut engine = WatcherEngine::new(
        matcher,
        follow_symlinks,
        Box::new(FakeEventSource::default()),
        loop_tx,
        resolved_tx,
      );
      engine.scan_scheduler.set_auto_pump(false);
      engine.scan_scheduler.set_max_concurrent(1);
      let mut pending_os_events: VecDeque<OsEvent> = VecDeque::new();
      while let Some(msg) = engine_rx.recv().await {
        match msg {
          EngineMsg::Close { done } => {
            close_testing_engine(&mut engine);
            let _ = done.send(Ok(()));
            break;
          }
          msg @ EngineMsg::Watch { .. } => {
            if engine.active_watch_batch.is_some() {
              engine.pending_control_ops.push_back(msg);
            } else {
              run_watch_msg(msg, &mut engine);
            }
          }
          EngineMsg::Os(ev) => {
            pending_os_events.push_back(ev);
            drain_pending_os_events(&mut pending_os_events, &mut engine);
          }
          other => {
            let mut on_err = |_err| {};
            handle_runtime_msg(other, &mut engine, &mut on_err);
            drain_pending_os_events(&mut pending_os_events, &mut engine);
            while engine.active_watch_batch.is_none()
              && let Some(queued) = engine.pending_control_ops.pop_front()
            {
              match queued {
                EngineMsg::Close { done } => {
                  close_testing_engine(&mut engine);
                  let _ = done.send(Ok(()));
                  return;
                }
                EngineMsg::Watch { .. } => run_watch_msg(queued, &mut engine),
                _ => {}
              }
            }
          }
        }
      }
    };

    crate::spawn_current_thread_runtime("rspack-test-analyzer", Box::pin(actor_loop), None);

    Self {
      engine_tx,
      events: tokio::sync::Mutex::new(events),
      reported_subs: Mutex::new(FxHashMap::default()),
    }
  }

  fn inspect<R: Send + 'static>(&self, f: impl FnOnce(&WatcherEngine) -> R + Send + 'static) -> R {
    let (tx, rx) = crate::graph::messages::sync_reply();
    let _ = self
      .engine_tx
      .send(EngineMsg::Inspect(Box::new(move |engine| {
        tx.send(f(engine));
      })));
    rx.recv().expect("test analyzer engine active")
  }

  fn inspect_mut<R: Send + 'static>(
    &self,
    f: impl FnOnce(&mut WatcherEngine) -> R + Send + 'static,
  ) -> R {
    let (tx, rx) = crate::graph::messages::sync_reply();
    let _ = self
      .engine_tx
      .send(EngineMsg::InspectMut(Box::new(move |engine| {
        tx.send(f(engine));
      })));
    rx.recv().expect("test analyzer engine active")
  }

  pub fn context_link_aliases(&self, target: &InternedPath) -> Vec<InternedPath> {
    let target = target.clone();
    self.inspect(move |engine| {
      let mut aliases = Vec::new();
      for (_, dw) in &engine.dirs {
        for (link_path, binding) in &dw.symlink_file_targets {
          if binding.target.watched_path() == Some(&target) {
            aliases.push(link_path.clone());
          }
        }
      }
      aliases
    })
  }

  pub fn dir_symlink_guard_state(&self, dir: &InternedPath) -> Option<(bool, bool)> {
    let norm = normalize_dir_path(dir);
    self.inspect(move |engine| {
      engine
        .dir_by_path
        .get(&norm)
        .and_then(|id| engine.dirs.get(*id))
        .map(|dw| (dw.is_symlink_dir, dw.parent_guard.is_some()))
    })
  }

  pub fn dir_watch_id(&self, dir: &InternedPath) -> Option<u64> {
    let norm = normalize_dir_path(dir);
    self.inspect(move |engine| {
      engine
        .dir_by_path
        .get(&norm)
        .and_then(|id| engine.dirs.get(*id))
        .and_then(|dw| dw.os_watch)
        .map(|w| slotmap::Key::data(&w).as_ffi())
    })
  }

  pub fn send_dir_self_removed(&self, dir: &InternedPath, event_path: &InternedPath) {
    let norm = normalize_dir_path(dir);
    let event_path = event_path.clone();
    self.inspect_mut(move |engine| {
      engine.scan_scheduler.set_auto_pump(true);
      if let Some(&dir_id) = engine.dir_by_path.get(&norm) {
        engine.engine_tx.send(EngineMsg::Os(OsEvent::PathRemoved {
          filename: event_path.file_name().map(str::to_owned),
          event_path,
          kind: FsEventKind::Remove,
          parent_dirs: smallvec::SmallVec::new(),
          self_dirs: smallvec::SmallVec::from_elem(dir_id, 1),
        }));
      }
    });
  }

  pub fn deliver_native_event_immediately(&self, event: Event) {
    self.inspect_mut(move |engine| {
      engine.scan_scheduler.set_auto_pump(true);
      let routed = Mutex::new(Vec::new());
      engine.event_source.route_test_notify(event, &|ev| {
        routed.lock().expect("routed events poisoned").push(ev);
      });
      let mut on_err = |_err| {};
      for ev in routed.into_inner().expect("routed events poisoned") {
        handle_runtime_msg(EngineMsg::Os(ev), engine, &mut on_err);
      }
    });
  }

  pub fn entry_stat_recheck_flags(
    &self,
    parent: &InternedPath,
    entry: &InternedPath,
  ) -> Option<(bool, bool, bool, bool)> {
    let norm = normalize_dir_path(parent);
    let entry = entry.clone();
    self.inspect(move |engine| {
      engine
        .dir_by_path
        .get(&norm)
        .and_then(|id| engine.dirs.get(*id))
        .and_then(|dw| dw.active_stats.get(&entry))
        .map(|active| {
          let flags = active.pending.unwrap_or_default();
          (
            active.pending.is_some(),
            flags.appeared,
            flags.explicit_remove,
            flags.skip_dir_sweep,
          )
        })
    })
  }

  pub fn is_scanning_idle(&self) -> bool {
    self.inspect(|engine| {
      engine.scan_scheduler.is_idle() && engine.dirs.values().all(|dw| !dw.scan.is_scanning())
    })
  }

  pub fn is_idle(&self) -> bool {
    self.inspect(|engine| {
      engine.scan_scheduler.is_idle()
        && engine.active_watch_batch.is_none()
        && engine
          .dirs
          .values()
          .all(|dw| !dw.scan.is_scanning() && dw.active_stats.is_empty())
    })
  }

  /// Exercise recursive root replacement independently of directory analysis.
  pub fn recursive_root_watcher(
    &self,
  ) -> impl FnMut(InternedPath) -> rspack_error::Result<()> + use<> {
    let engine_tx = crate::graph::messages::WeakEngineTx::new(&self.engine_tx);
    let active_root: Arc<Mutex<Option<InternedPath>>> = Arc::new(Mutex::new(None));
    let mut watcher = notify::RecommendedWatcher::new(
      move |res: notify::Result<Event>| {
        if let Ok(event) = res {
          engine_tx.send(EngineMsg::InspectMut(Box::new(move |engine| {
            let os_events = Mutex::new(Vec::new());
            engine.event_source.route_test_notify(event.clone(), &|ev| {
              os_events.lock().expect("os events poisoned").push(ev);
            });
            let mut routed = os_events.into_inner().expect("os events poisoned");
            if routed.is_empty() {
              recover_appeared_dirs(engine);
              let retry = Mutex::new(Vec::new());
              engine.event_source.route_test_notify(event, &|ev| {
                retry.lock().expect("os events poisoned").push(ev);
              });
              routed = retry.into_inner().expect("os events poisoned");
            }
            let sink_tx = engine.engine_tx.clone();
            for ev in routed {
              sink_tx.send(EngineMsg::Os(ev));
            }
          })));
        }
      },
      notify::Config::default().with_follow_symlinks(false),
    )
    .expect("create recursive root watcher");

    move |path: InternedPath| {
      let norm = normalize_dir_path(&path);
      watcher
        .watch(os_dir_path(&norm).as_std_path(), RecursiveMode::Recursive)
        .map_err(|err| rspack_error::error!(err.to_string()))?;
      let mut slot = active_root.lock().expect("active root poisoned");
      if let Some(prev) = slot.replace(norm.clone())
        && prev != norm
      {
        let _ = watcher.unwatch(os_dir_path(&prev).as_std_path());
      }
      Ok(())
    }
  }

  pub async fn update(
    &self,
    files: (Vec<InternedPath>, Vec<InternedPath>),
    contexts: (Vec<InternedPath>, Vec<InternedPath>),
    missing: (Vec<InternedPath>, Vec<InternedPath>),
  ) -> rspack_error::Result<()> {
    let all_empty = files.0.is_empty()
      && files.1.is_empty()
      && contexts.0.is_empty()
      && contexts.1.is_empty()
      && missing.0.is_empty()
      && missing.1.is_empty();
    self.inspect_mut(|engine| {
      engine.scan_scheduler.set_auto_pump(false);
      engine.scan_scheduler.set_max_concurrent(1);
    });
    if all_empty {
      let (done_tx, done_rx) = oneshot::channel();
      let _ = self
        .engine_tx
        .send(EngineMsg::InspectMut(Box::new(move |engine| {
          refresh_testing_dirs(engine);
          engine.scan_scheduler.set_auto_pump(true);
          for req in engine.scan_scheduler.take_queued() {
            engine.scan_scheduler.enqueue(req);
          }
          engine.waiting_watch_dones.push(done_tx);
          engine.flush_waiting_watch_dones();
        })));
      let _ = done_rx.await;
      wait_existing_scans(self).await;
      drain_channel(&self.events).await;
      return Ok(());
    }
    self.inspect_mut(|engine| {
      recover_appeared_dirs(engine);
    });
    let (done_tx, done_rx) = oneshot::channel();
    let _ = self.engine_tx.send(EngineMsg::Watch {
      files,
      directories: contexts,
      missing,
      start_time: SystemTime::now(),
      aggregate_handler: Box::new(NoopAgg),
      event_handler: Box::new(NoopEv),
      done: done_tx,
    });
    let _ = done_rx.await;
    self.inspect_mut(|engine| {
      link_nested_external_dirs(engine);
      let queued = engine.scan_scheduler.take_queued();
      engine.scan_scheduler.set_auto_pump(true);
      for req in queued {
        if let Some(dw) = engine.dirs.get_mut(req.dir_id) {
          dw.scan.cancel();
        }
      }
    });
    wait_existing_scans(self).await;
    drain_channel(&self.events).await;
    Ok(())
  }

  pub async fn watch_update(
    &self,
    files: (Vec<InternedPath>, Vec<InternedPath>),
    contexts: (Vec<InternedPath>, Vec<InternedPath>),
    missing: (Vec<InternedPath>, Vec<InternedPath>),
  ) {
    let (done_tx, done_rx) = oneshot::channel();
    let _ = self.engine_tx.send(EngineMsg::Watch {
      files,
      directories: contexts,
      missing,
      start_time: SystemTime::now(),
      aggregate_handler: Box::new(NoopAgg),
      event_handler: Box::new(NoopEv),
      done: done_tx,
    });
    let _ = done_rx.await;
  }

  pub async fn register_and_scan_context(
    &self,
    context: InternedPath,
    start_time: SystemTime,
  ) -> rspack_error::Result<Vec<InternedPath>> {
    self.inspect_mut(|engine| {
      engine.scan_scheduler.set_auto_pump(true);
    });
    let (done_tx, done_rx) = oneshot::channel();
    let _ = self.engine_tx.send(EngineMsg::Watch {
      files: Default::default(),
      directories: (vec![context], Vec::new()),
      missing: Default::default(),
      start_time,
      aggregate_handler: Box::new(NoopAgg),
      event_handler: Box::new(NoopEv),
      done: done_tx,
    });
    let _ = done_rx.await;
    loop {
      let done = self.inspect(|engine| {
        engine.scan_scheduler.is_idle()
          && engine.active_watch_batch.is_none()
          && engine.dirs.values().all(|dw| !dw.scan.is_scanning())
      });
      if done {
        break;
      }
      tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let active_subs = self.inspect_mut(|engine| {
      engine.scan_scheduler.set_auto_pump(false);
      engine.scan_scheduler.set_max_concurrent(1);
      snapshot_reported_states(engine)
    });
    {
      let mut reported = self.reported_subs.lock().expect("reported subs poisoned");
      reported.extend(active_subs);
    }
    let mut changed = Vec::new();
    let mut events = self.events.lock().await;
    while let Ok(batch) = events.try_recv() {
      changed.extend(
        batch
          .raw
          .into_iter()
          .filter(|ev| ev.kind != crate::RawEventKind::ContextRemove)
          .map(|ev| ev.path)
          .chain(batch.recovered.into_iter().map(|ev| ev.path)),
      );
    }
    Ok(changed)
  }

  pub fn collect_time_info_entries(&self) -> (TimeInfoEntries, TimeInfoEntries) {
    let (reply_tx, reply_rx) = crate::graph::messages::sync_reply();
    let _ = self
      .engine_tx
      .send(EngineMsg::CollectTimeInfo { reply: reply_tx });
    reply_rx
      .recv()
      .map_or_else(|| (Vec::new(), Vec::new()), |draft| draft.finalize())
  }

  pub fn analyze(&self) -> Vec<(InternedPath, RecursiveMode)> {
    self.inspect(|engine| {
      engine
        .event_source
        .watched_paths()
        .into_iter()
        .map(|path| (path, RecursiveMode::NonRecursive))
        .collect()
    })
  }

  pub fn invalidate_path(&self, _path: &InternedPath) {
    self.inspect_mut(move |engine| {
      refresh_testing_dirs(engine);
    });
  }

  pub fn on_native_event(&self, event: Event) {
    self.inspect_mut(move |engine| {
      let need_rescan = event.need_rescan();
      let is_folder_create = matches!(event.kind, EventKind::Create(CreateKind::Folder));
      let event_kind = event.kind;
      let event_paths: Vec<InternedPath> = event
        .paths
        .iter()
        .map(|p| normalize_dir_path(&InternedPath::from(p.as_path().to_str().unwrap_or(""))))
        .collect();
      let os_events = Mutex::new(Vec::new());
      if need_rescan {
        os_events
          .lock()
          .expect("os events poisoned")
          .push(OsEvent::RescanAll);
      }
      engine.event_source.route_test_notify(event, &|ev| {
        os_events.lock().expect("os events poisoned").push(ev);
      });
      let os_events = os_events.into_inner().expect("os events poisoned");

      if is_folder_create && trigger_folder_create_scan(engine, &event_paths) {
        return;
      }

      if os_events.is_empty() && !need_rescan {
        let mut recovered_ancestor = false;
        for p in &event_paths {
          let mut to_recover = Vec::new();
          for ancestor in p.ancestors().skip(1) {
            let ancestor_norm = normalize_dir_path(&InternedPath::from(ancestor));
            if let Some(&dir_id) = engine.dir_by_path.get(&ancestor_norm)
              && !engine.dirs[dir_id].exists
              && probe_directory(os_dir_path(&ancestor_norm).as_ref()).0
            {
              to_recover.push(dir_id);
            }
          }
          for dir_id in to_recover.into_iter().rev() {
            engine.recover_directory(dir_id, current_time());
            recovered_ancestor = true;
          }
          if recovered_ancestor {
            continue;
          }
          for ancestor in p.ancestors().skip(1) {
            let ancestor_norm = normalize_dir_path(&InternedPath::from(ancestor));
            if let Some(&dir_id) = engine.dir_by_path.get(&ancestor_norm)
              && engine.dirs[dir_id].exists
              && engine.dirs[dir_id].nested_watching
            {
              let kind = if matches!(event_kind, EventKind::Remove(_)) {
                ChangeKind::Unlink
              } else {
                ChangeKind::Change
              };
              engine.dispatch_queue.push_back(DirEvent::DirChanged {
                dir: dir_id,
                item: p.clone(),
                safe_time: current_time(),
                initial: false,
                kind,
              });
              break;
            }
          }
        }
      }

      let dispatched = engine.drain_dispatch();
      engine.emit_resolved_if_any(dispatched);

      engine.scan_scheduler.set_auto_pump(true);
      let tx = engine.engine_tx.clone();
      for ev in os_events {
        tx.send(EngineMsg::Os(ev));
      }
    });
  }

  pub fn on_scanned_change(&self, path: &InternedPath) {
    let _ = self.engine_tx.send(EngineMsg::TriggerInjected {
      path: path.clone(),
      kind: FsEventKind::Change,
    });
  }

  pub fn scan(&self, start_time: SystemTime) {
    let start_ms = system_time_to_millis(start_time).max(1);
    let reported = self
      .reported_subs
      .lock()
      .expect("reported subs poisoned")
      .clone();
    let active_subs = self.inspect_mut(move |engine| {
      engine.scan_scheduler.set_auto_pump(true);
      recover_appeared_dirs(engine);
      engine.dispatch_queue.clear();
      for (_, sub) in &mut engine.subs {
        if sub.is_active()
          && matches!(
            sub.consumer,
            SubConsumer::ExternalEntry { .. } | SubConsumer::ExternalDir { .. }
          )
        {
          sub.start_time = start_ms;
        }
      }
      collect_fresh_attach_notices(engine, &reported, start_ms);
      let events = engine.drain_dispatch();
      engine.emit_resolved_if_any(events);
      for req in engine.scan_scheduler.take_queued() {
        engine.scan_scheduler.enqueue(req);
      }
      let mut initial_dirs: Vec<DirId> = engine
        .dirs
        .iter()
        .filter(|(_, dw)| dw.scan.needs_initial_scan())
        .map(|(id, _)| id)
        .collect();
      initial_dirs.sort_by_key(|&id| {
        let dw = &engine.dirs[id];
        (dw.exists, std::cmp::Reverse(dw.path.as_str().len()))
      });
      for dir_id in initial_dirs {
        engine.schedule_scan(dir_id, ScanMode::Initial);
      }
      snapshot_reported_states(engine)
    });
    let mut guard = self.reported_subs.lock().expect("reported subs poisoned");
    guard.extend(active_subs);
  }

  /// Process all entries in one dispatch, without filesystem or timer callbacks.
  pub fn dispatch_logical_entries(
    &self,
    entries: Vec<(InternedPath, FsEventKind)>,
  ) -> Option<AnalyzedEvents> {
    self.inspect_mut(move |engine| {
      for (path, kind) in entries {
        engine.dispatch_queue.push_back(DirEvent::LogicalEntry {
          path,
          kind,
          initial: false,
        });
      }
      engine.drain_dispatch().map(AnalyzedEvents::from)
    })
  }

  pub async fn next_events(&mut self) -> Vec<(InternedPath, FsEventKind)> {
    self.next_event_batch().await.dependencies
  }

  pub async fn next_event_batch(&mut self) -> AnalyzedEvents {
    let events = self
      .events
      .get_mut()
      .recv()
      .await
      .expect("event processor should remain active");
    events.into()
  }

  pub fn drain_events(&mut self) -> Vec<AnalyzedEvents> {
    let mut batches = Vec::new();
    let rx = self.events.get_mut();
    while let Ok(events) = rx.try_recv() {
      batches.push(events.into());
    }
    batches
  }
}

impl From<ResolvedEvents> for AnalyzedEvents {
  fn from(events: ResolvedEvents) -> Self {
    let into_pair = |event: crate::FsEvent| (event.path, event.kind);
    let mut context_removal = None;
    let mut raw = Vec::with_capacity(events.raw.len() + events.recovered.len());
    for event in events.raw {
      if let Some(kind) = event.kind.as_fs_event_kind() {
        raw.push((event.path, kind));
      } else if context_removal.is_none() {
        context_removal = Some(event.path);
      }
    }
    raw.extend(events.recovered.into_iter().map(into_pair));
    AnalyzedEvents {
      dependencies: events.dependencies.into_iter().map(into_pair).collect(),
      raw,
      context_removal,
    }
  }
}

impl Drop for DirectoryAnalyzer {
  fn drop(&mut self) {
    let (done_tx, _done_rx) = oneshot::channel();
    let _ = self.engine_tx.send(EngineMsg::Close { done: done_tx });
  }
}

fn close_testing_engine(engine: &mut WatcherEngine) {
  engine.closed = true;
  engine.scan_scheduler.clear();
  for (_, dw) in &mut engine.dirs {
    dw.scan.cancel();
  }
  engine.event_source.close();
  for wait_done in engine.waiting_watch_dones.drain(..) {
    let _ = wait_done.send(());
  }
}

async fn wait_existing_scans(analyzer: &DirectoryAnalyzer) {
  loop {
    let done = analyzer.inspect(|engine| {
      engine.scan_scheduler.is_idle()
        && engine
          .dirs
          .values()
          .all(|dw| !dw.exists || !dw.scan.is_scanning())
    });
    if done {
      break;
    }
    tokio::time::sleep(Duration::from_millis(1)).await;
  }
}

async fn drain_channel(events: &tokio::sync::Mutex<UnboundedReceiver<ResolvedEvents>>) {
  tokio::task::yield_now().await;
  let mut rx = events.lock().await;
  while rx.try_recv().is_ok() {}
}

fn run_watch_msg(msg: EngineMsg, engine: &mut WatcherEngine) {
  let EngineMsg::Watch {
    files,
    directories,
    missing,
    start_time,
    done,
    ..
  } = msg
  else {
    return;
  };
  if engine.closed {
    let _ = done.send(());
    return;
  }
  let events = engine.start_watch_batch(files, directories, missing, start_time, done);
  engine.emit_resolved_if_any(events);
  if engine.active_watch_batch.is_none() {
    engine.flush_deferred_batch_scans();
    let _ = engine.event_source.flush_plan();
    engine.flush_waiting_watch_dones();
  }
}

fn drain_pending_os_events(pending: &mut VecDeque<OsEvent>, engine: &mut WatcherEngine) {
  let mut on_err = |_err| {};
  while let Some(front) = pending.front() {
    let blocked_by_active_stat = matches!(
      front,
      OsEvent::Entry {
        filename: Some(_),
        ..
      } | OsEvent::PathRemoved {
        filename: Some(_),
        ..
      }
    ) && engine.dirs.values().any(|dw| !dw.active_stats.is_empty());
    if blocked_by_active_stat {
      break;
    }
    let ev = pending.pop_front().expect("checked front");
    if matches!(ev, OsEvent::RescanAll) {
      refresh_missing_and_recover(engine, false);
    }
    handle_runtime_msg(EngineMsg::Os(ev), engine, &mut on_err);
  }
}
