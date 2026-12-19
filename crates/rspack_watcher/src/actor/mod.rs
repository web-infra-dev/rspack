mod control;
mod events;
mod messages;
mod recovery;
mod scan_session;
mod watch_sync;

use std::sync::{Arc, Mutex, PoisonError};

use control::{ControlEffects, ControlOp, ControlState, RefreshAction};
use events::{EventQueueState, QueuedEvent};
pub(crate) use messages::{ActorMsg, WatchRequest, WeakActorTx, sync_oneshot};
use scan_session::{ScanSessionManager, ScanSessionPurpose};
use tokio::sync::{mpsc, oneshot};

#[cfg(feature = "testing")]
use crate::{
  FsEvent, FsEventKind,
  directory_watcher::WatcherSubKind,
  paths::{LogicalPath, TargetRef, normalize_dir_path, owner_path},
};
use crate::{
  FsWatcherOptions, ResolvedEvents, USE_DIRECTORY_WATCHES,
  analyzer::{Analyzer, RecommendedAnalyzer},
  event_source::{OsEvent, SharedEventSource, native::NativeEventSource},
  executor::Executor,
  scan::{DirWatchHook, ScanScheduler},
  subscriptions::SubscriptionState,
};

pub(super) struct ActorEnv<A: Analyzer> {
  pub(super) state: Arc<SubscriptionState>,
  pub(super) analyzer: A,
  pub(super) event_source: Option<SharedEventSource>,
  pub(super) resolved_tx: mpsc::UnboundedSender<ResolvedEvents>,
  pub(super) actor_tx: WeakActorTx,
}

impl<A: Analyzer> ActorEnv<A> {
  pub(super) fn watch_hook(&self) -> Option<&dyn DirWatchHook> {
    self
      .event_source
      .as_ref()
      .filter(|_| USE_DIRECTORY_WATCHES || self.state.manager.follow_symlinks)
      .map(|es| es.as_ref() as &dyn DirWatchHook)
  }
}

struct WatcherActor<A: Analyzer> {
  env: ActorEnv<A>,
  scan_sessions: ScanSessionManager,
  control: ControlState,
  events: EventQueueState,
}

impl<A: Analyzer> WatcherActor<A> {
  fn new(
    state: Arc<SubscriptionState>,
    event_source: Option<SharedEventSource>,
    resolved_tx: mpsc::UnboundedSender<ResolvedEvents>,
    actor_tx: WeakActorTx,
  ) -> Self {
    let scan_tx = actor_tx.clone();
    let scheduler = ScanScheduler::new(
      Arc::clone(&state.manager.ignored),
      state.manager.follow_symlinks,
      state.manager.cancel_signal(),
      Arc::new(move |completed| {
        scan_tx.send(ActorMsg::ScanCompleted(completed));
      }),
    );
    Self {
      env: ActorEnv {
        state,
        analyzer: A::default(),
        event_source,
        resolved_tx,
        actor_tx,
      },
      scan_sessions: ScanSessionManager::new(scheduler),
      control: ControlState::default(),
      events: EventQueueState::default(),
    }
  }

  #[cfg(feature = "testing")]
  fn enqueue_scanned_events(&mut self, events: Vec<FsEvent>) {
    if events.is_empty() {
      return;
    }
    let items: Vec<_> = events
      .into_iter()
      .map(|event| QueuedEvent::Scan {
        event,
        retargeted_links: Vec::new(),
      })
      .collect();
    self.events.enqueue_many_and_pump(items, &self.env);
  }

  async fn apply_control_effects(
    &mut self,
    effects: ControlEffects,
    executor: &mut Option<Executor>,
  ) {
    let mut pending_scanned = effects.scanned_events;
    let mut next_refresh = effects.refresh;

    loop {
      if !pending_scanned.is_empty() {
        let items = std::mem::take(&mut pending_scanned)
          .into_iter()
          .map(|(event, retargeted_links)| QueuedEvent::Scan {
            event,
            retargeted_links,
          })
          .collect::<Vec<_>>();
        self.events.enqueue_many_and_pump(items, &self.env);
      }

      let pumped = if let RefreshAction::Finished {
        event_id,
        retargeted,
      } = next_refresh
      {
        let next_op = self.events.on_refresh_file_link_done(
          event_id,
          retargeted,
          &self.env,
          &mut self.scan_sessions,
        );
        if let Some(op) = next_op {
          self
            .control
            .enqueue_or_start(op, &self.env, executor, &mut self.scan_sessions)
            .await
        } else {
          self
            .control
            .pump_pending(&self.env, executor, &mut self.scan_sessions)
            .await
        }
      } else {
        self
          .control
          .pump_pending(&self.env, executor, &mut self.scan_sessions)
          .await
      };
      pending_scanned = pumped.scanned_events;
      next_refresh = pumped.refresh;
      if pending_scanned.is_empty() && matches!(next_refresh, RefreshAction::None) {
        break;
      }
    }
  }

  async fn run_control_op(&mut self, op: ControlOp, executor: &mut Option<Executor>) {
    let effects = self
      .control
      .enqueue_or_start(op, &self.env, executor, &mut self.scan_sessions)
      .await;
    self.apply_control_effects(effects, executor).await;
  }

  async fn handle_msg(&mut self, msg: ActorMsg, executor: &mut Option<Executor>) {
    match msg {
      ActorMsg::Watch(req) => self.run_control_op(ControlOp::Watch(req), executor).await,
      ActorMsg::WatchItemReady { batch_id, item } => {
        self
          .control
          .on_watch_item_ready(batch_id, item, &self.env.state);
      }
      ActorMsg::WatchBatchDone { batch_id } => {
        let effects = self
          .control
          .on_watch_batch_done(batch_id, &self.env, executor, &mut self.scan_sessions)
          .await;
        self.apply_control_effects(effects, executor).await;
      }
      ActorMsg::PruneDemoteDone { outcomes } => {
        let effects = self
          .control
          .on_prune_demote_done(outcomes, &self.env, executor, &mut self.scan_sessions)
          .await;
        self.apply_control_effects(effects, executor).await;
      }
      ActorMsg::FileLinkResolved { event_id, updates } => {
        let effects = self.control.on_file_link_resolved(
          event_id,
          updates,
          &self.env,
          executor,
          &mut self.scan_sessions,
        );
        self.apply_control_effects(effects, executor).await;
      }
      ActorMsg::Os(ev) => match ev {
        OsEvent::Path {
          event,
          appeared,
          invalidate_analyzer,
        } => {
          if invalidate_analyzer {
            self.env.analyzer.invalidate_path(&event.path);
          }
          self
            .events
            .enqueue_and_pump(QueuedEvent::Disk { event, appeared }, &self.env);
        }
        OsEvent::RescanAll => self.env.analyzer.invalidate_all(),
      },
      ActorMsg::TriggerInjected { path, kind } => {
        self.env.analyzer.invalidate_path(&path);
        self
          .events
          .enqueue_and_pump(QueuedEvent::Injected { path, kind }, &self.env);
      }
      ActorMsg::InjectedResolved {
        event_id,
        ignored,
        physical,
      } => {
        self
          .events
          .on_injected_resolved(event_id, ignored, physical, &self.env);
      }
      ActorMsg::EventStatCompleted(completed) => {
        if let Some(op) =
          self
            .events
            .on_stat_completed(completed, &self.env, &mut self.scan_sessions)
        {
          self.run_control_op(op, executor).await;
        }
      }
      ActorMsg::AbsentDirsProbed { event_id, probed } => {
        if let Some(op) =
          self
            .events
            .on_absent_dirs_probed(event_id, probed, &self.env, &mut self.scan_sessions)
        {
          self.run_control_op(op, executor).await;
        }
      }
      ActorMsg::ScanCompleted(completed) => {
        let finished = self.scan_sessions.handle_scan_completed(
          completed,
          &self.env.state.manager,
          self.env.watch_hook(),
        );
        if let Some((purpose, events)) = finished {
          match purpose {
            ScanSessionPurpose::EventRecovery { event_id, stage } => {
              if let Some(op) = self.events.on_recovery_scan_finished(
                event_id,
                stage,
                events,
                &self.env,
                &mut self.scan_sessions,
              ) {
                self.run_control_op(op, executor).await;
              }
            }
            #[cfg(feature = "testing")]
            ScanSessionPurpose::TestingScan => self.enqueue_scanned_events(events),
            other => {
              let effects = self
                .control
                .on_scan_session_finished(other, events, &self.env.state);
              self.apply_control_effects(effects, executor).await;
            }
          }
        }
      }
      ActorMsg::CollectTimeInfo { reply } => {
        reply.send(self.env.state.manager.collect_time_info_entries());
      }
      ActorMsg::IndexSizes { reply } => {
        reply.send(self.env.state.index_sizes());
      }
      #[cfg(feature = "testing")]
      ActorMsg::TestingUpdate {
        files,
        directories,
        missing,
        start_time,
        scan_initial,
        done,
      } => {
        self
          .run_control_op(
            ControlOp::TestingUpdate {
              files,
              directories,
              missing,
              start_time,
              scan_initial,
              done,
            },
            executor,
          )
          .await;
      }
      #[cfg(feature = "testing")]
      ActorMsg::TestingScan { start_time } => self.start_testing_scan(start_time),
      #[cfg(feature = "testing")]
      ActorMsg::TestingScanMtimesReady { start_ms, mtimes } => {
        self.apply_testing_scan(start_ms, mtimes);
      }
      #[cfg(feature = "testing")]
      ActorMsg::TestingScannedChange { path } => {
        self.events.enqueue_and_pump(
          QueuedEvent::Scan {
            event: FsEvent::new(path, FsEventKind::Change),
            retargeted_links: Vec::new(),
          },
          &self.env,
        );
      }
      #[cfg(feature = "testing")]
      ActorMsg::Inspect(inspect) => inspect(&self.env.state),
      #[cfg(feature = "testing")]
      ActorMsg::TestingAnalyze { reply } => {
        let patterns = self
          .env
          .analyzer
          .analyze(self.env.state.view())
          .into_iter()
          .map(|p| (p.path, p.mode))
          .collect();
        reply.send(patterns);
      }
      #[cfg(feature = "testing")]
      ActorMsg::TestingInvalidatePath { path, reply } => {
        self.env.analyzer.invalidate_path(&path);
        reply.send(());
      }
      ActorMsg::Close { .. } => {}
    }
  }

  #[cfg(feature = "testing")]
  fn start_testing_scan(&mut self, start_time: std::time::SystemTime) {
    let start_ms = rspack_util::time::system_time_to_millis(start_time);
    let warm_dirs: Vec<_> = if start_ms > 0 {
      self
        .env
        .state
        .view()
        .directories()
        .1
        .iter()
        .map(|dir| normalize_dir_path(&dir))
        .filter(|norm| {
          self
            .env
            .state
            .manager
            .directories
            .get(norm)
            .is_some_and(|dw| !dw.scan().needs_initial_scan())
        })
        .collect()
    } else {
      Vec::new()
    };
    if warm_dirs.is_empty() {
      self.apply_testing_scan(start_ms, Default::default());
      return;
    }
    let tx = self.env.actor_tx.clone();
    let cancel = self.env.state.manager.cancel_signal();
    tokio::spawn(async move {
      let Ok(mtimes) = tokio::task::spawn_blocking(move || {
        warm_dirs
          .into_iter()
          .map(|norm| {
            let mtime = crate::time::disk_mtime(&norm);
            (norm, mtime)
          })
          .collect()
      })
      .await
      else {
        return;
      };
      if !cancel.is_cancelled() {
        tx.send(ActorMsg::TestingScanMtimesReady { start_ms, mtimes });
      }
    });
  }

  #[cfg(feature = "testing")]
  fn apply_testing_scan(
    &mut self,
    start_ms: u64,
    mtimes: rspack_paths::InternedPathMap<Option<std::time::SystemTime>>,
  ) {
    let view = self.env.state.view();
    let added_files: Vec<_> = view.files().1.iter().map(|p| p.clone()).collect();
    let added_dirs: Vec<_> = view.directories().1.iter().map(|p| p.clone()).collect();
    let added_missing: Vec<_> = view.missing().1.iter().map(|p| p.clone()).collect();
    let manager = &self.env.state.manager;
    let mut initial_scan_dirs = Vec::new();
    let mut seen_initial_dirs = rspack_util::fx_hash::FxHashSet::default();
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
      if let Some(dir) = owner_path(&path)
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
          events.push(FsEvent::new(logical.into_interned(), ev_kind));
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
          let dir_mtime = mtimes.get(&norm).copied().flatten();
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

    self.enqueue_scanned_events(events);
    if !initial_scan_dirs.is_empty()
      && let scan_session::SessionStartOutcome::FinishedImmediately { events, .. } =
        self.scan_sessions.start_session(
          &self.env.state.manager,
          None,
          initial_scan_dirs,
          true,
          false,
          ScanSessionPurpose::TestingScan,
        )
    {
      self.enqueue_scanned_events(events);
    }
  }

  async fn shutdown(&mut self, executor: &mut Option<Executor>) {
    self.env.state.manager.close();
    if let Some(event_source) = &self.env.event_source {
      event_source.lock().expect("lock event source").close();
    }
    self.control.shutdown();
    self.events.shutdown();
    self.scan_sessions.clear();
    if let Some(exec) = executor.as_mut() {
      exec.close().await;
    }
  }
}

pub(crate) fn spawn_actor_thread(
  options: &FsWatcherOptions,
  state: Arc<SubscriptionState>,
  executor: Executor,
  actor_tx: WeakActorTx,
  actor_rx: mpsc::UnboundedReceiver<ActorMsg>,
  resolved_tx: mpsc::UnboundedSender<ResolvedEvents>,
) -> std::thread::JoinHandle<()> {
  let sink_tx = actor_tx.clone();
  let sink = Arc::new(move |ev: OsEvent| {
    sink_tx.send(ActorMsg::Os(ev));
  });
  let event_source: SharedEventSource = Arc::new(Mutex::new(Box::new(NativeEventSource::new(
    options.poll_interval,
    sink,
  ))));

  spawn_actor_thread_inner::<RecommendedAnalyzer>(
    "rspack-fs-watcher",
    state,
    Some(event_source),
    Some(executor),
    actor_tx,
    actor_rx,
    resolved_tx,
  )
}

#[cfg(feature = "testing")]
pub(crate) fn spawn_testing_actor_thread(
  state: Arc<SubscriptionState>,
  actor_tx: WeakActorTx,
  actor_rx: mpsc::UnboundedReceiver<ActorMsg>,
  resolved_tx: mpsc::UnboundedSender<ResolvedEvents>,
) -> std::thread::JoinHandle<()> {
  spawn_actor_thread_inner::<crate::analyzer::WatcherDirectoriesAnalyzer>(
    "rspack-test-analyzer",
    state,
    None,
    None,
    actor_tx,
    actor_rx,
    resolved_tx,
  )
}

fn spawn_actor_thread_inner<A: Analyzer>(
  thread_name: &str,
  state: Arc<SubscriptionState>,
  event_source: Option<SharedEventSource>,
  executor: Option<Executor>,
  actor_tx: WeakActorTx,
  actor_rx: mpsc::UnboundedReceiver<ActorMsg>,
  resolved_tx: mpsc::UnboundedSender<ResolvedEvents>,
) -> std::thread::JoinHandle<()> {
  let close_dones: Arc<Mutex<Vec<oneshot::Sender<rspack_error::Result<()>>>>> = Default::default();
  let notify_dones = Arc::clone(&close_dones);

  crate::spawn_current_thread_runtime(
    thread_name,
    Box::pin(run_actor_loop::<A>(
      state,
      event_source,
      executor,
      actor_tx,
      actor_rx,
      resolved_tx,
      close_dones,
    )),
    Some(Box::new(move || {
      let dones = std::mem::take(&mut *notify_dones.lock().unwrap_or_else(PoisonError::into_inner));
      for done in dones {
        let _ = done.send(Ok(()));
      }
    })),
  )
}

#[inline(never)]
async fn run_actor_loop<A: Analyzer>(
  state: Arc<SubscriptionState>,
  event_source: Option<SharedEventSource>,
  mut executor: Option<Executor>,
  actor_tx: WeakActorTx,
  mut actor_rx: mpsc::UnboundedReceiver<ActorMsg>,
  resolved_tx: mpsc::UnboundedSender<ResolvedEvents>,
  close_dones_slot: Arc<Mutex<Vec<oneshot::Sender<rspack_error::Result<()>>>>>,
) {
  let mut actor = WatcherActor::<A>::new(state, event_source, resolved_tx, actor_tx);
  let mut close_dones: Vec<oneshot::Sender<rspack_error::Result<()>>> = Vec::new();

  while let Some(msg) = actor_rx.recv().await {
    if let ActorMsg::Close { done } = msg {
      close_dones.push(done);
      actor_rx.close();
      while let Ok(rem) = actor_rx.try_recv() {
        reject_or_collect_close(rem, &mut close_dones);
      }
      break;
    }
    actor.handle_msg(msg, &mut executor).await;
  }

  actor.shutdown(&mut executor).await;
  *close_dones_slot
    .lock()
    .unwrap_or_else(PoisonError::into_inner) = close_dones;
}

#[inline(never)]
fn reject_or_collect_close(
  msg: ActorMsg,
  close_dones: &mut Vec<oneshot::Sender<rspack_error::Result<()>>>,
) {
  match msg {
    ActorMsg::Watch(req) => ControlState::reject_op(ControlOp::Watch(req)),
    #[cfg(feature = "testing")]
    ActorMsg::TestingUpdate { done, .. } => {
      let _ = done.send(Vec::new());
    }
    ActorMsg::Close { done } => close_dones.push(done),
    _ => {}
  }
}
