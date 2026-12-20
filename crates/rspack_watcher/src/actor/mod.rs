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
  #[inline(never)]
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
        scan_tx.send(ActorMsg::ScanCompleted(Box::new(completed)));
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

  #[inline(never)]
  async fn apply_control_effects(
    &mut self,
    mut effects: ControlEffects,
    executor: &mut Option<Executor>,
  ) {
    loop {
      if let Some(pending) = effects.pending_exec.take() {
        if let Some(exec) = executor.as_mut() {
          exec
            .wait_for_execute(pending.event_aggregate_handler, pending.event_handler)
            .await;
        }
        let watch_eff = self.control.finish_watch_after_exec(
          pending.delta,
          pending.done,
          &self.env,
          &mut self.scan_sessions,
        );
        effects.scanned_events.extend(watch_eff.scanned_events);
        if !matches!(watch_eff.refresh, RefreshAction::None) {
          effects.refresh = watch_eff.refresh;
        }
      }

      if !effects.scanned_events.is_empty() {
        let items = std::mem::take(&mut effects.scanned_events)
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
      } = std::mem::take(&mut effects.refresh)
      {
        if let Some(op) = self.events.on_refresh_file_link_done(
          event_id,
          retargeted,
          &self.env,
          &mut self.scan_sessions,
        ) {
          self
            .control
            .enqueue_or_start(op, &self.env, executor.as_ref(), &mut self.scan_sessions)
        } else {
          self
            .control
            .pump_pending(&self.env, executor.as_ref(), &mut self.scan_sessions)
        }
      } else {
        self
          .control
          .pump_pending(&self.env, executor.as_ref(), &mut self.scan_sessions)
      };

      if pumped.is_empty() {
        break;
      }
      effects = pumped;
    }
  }

  #[inline(never)]
  fn handle_msg(&mut self, msg: ActorMsg, executor: Option<&Executor>) -> ControlEffects {
    match msg {
      ActorMsg::Watch(req) => self.control.enqueue_or_start(
        ControlOp::Watch(req),
        &self.env,
        executor,
        &mut self.scan_sessions,
      ),
      ActorMsg::WatchItemReady { batch_id, item } => {
        self
          .control
          .on_watch_item_ready(batch_id, *item, &self.env.state);
        ControlEffects::default()
      }
      ActorMsg::WatchBatchDone { batch_id } => {
        self
          .control
          .on_watch_batch_done(batch_id, &self.env, executor, &mut self.scan_sessions)
      }
      ActorMsg::PruneDemoteDone { outcomes } => {
        self
          .control
          .on_prune_demote_done(outcomes, &self.env, executor, &mut self.scan_sessions)
      }
      ActorMsg::FileLinkResolved { event_id, updates } => self.control.on_file_link_resolved(
        event_id,
        updates,
        &self.env,
        executor,
        &mut self.scan_sessions,
      ),
      ActorMsg::Os(ev) => {
        match ev {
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
        }
        ControlEffects::default()
      }
      ActorMsg::TriggerInjected { path, kind } => {
        self.env.analyzer.invalidate_path(&path);
        self
          .events
          .enqueue_and_pump(QueuedEvent::Injected { path, kind }, &self.env);
        ControlEffects::default()
      }
      ActorMsg::InjectedResolved {
        event_id,
        ignored,
        physical,
      } => {
        self
          .events
          .on_injected_resolved(event_id, ignored, physical, &self.env);
        ControlEffects::default()
      }
      ActorMsg::EventStatCompleted(completed) => self
        .events
        .on_stat_completed(*completed, &self.env, &mut self.scan_sessions)
        .map_or_default(|op| {
          self
            .control
            .enqueue_or_start(op, &self.env, executor, &mut self.scan_sessions)
        }),
      ActorMsg::AbsentDirsProbed { event_id, probed } => self
        .events
        .on_absent_dirs_probed(event_id, probed, &self.env, &mut self.scan_sessions)
        .map_or_default(|op| {
          self
            .control
            .enqueue_or_start(op, &self.env, executor, &mut self.scan_sessions)
        }),
      ActorMsg::ScanCompleted(completed) => {
        let finished = self.scan_sessions.handle_scan_completed(
          *completed,
          &self.env.state.manager,
          self.env.watch_hook(),
        );
        let Some((purpose, events)) = finished else {
          return ControlEffects::default();
        };
        match purpose {
          ScanSessionPurpose::EventRecovery { event_id, stage } => self
            .events
            .on_recovery_scan_finished(event_id, stage, events, &self.env, &mut self.scan_sessions)
            .map_or_default(|op| {
              self
                .control
                .enqueue_or_start(op, &self.env, executor, &mut self.scan_sessions)
            }),
          #[cfg(feature = "testing")]
          ScanSessionPurpose::TestingScan => {
            self.enqueue_scanned_events(events);
            ControlEffects::default()
          }
          other => self
            .control
            .on_scan_session_finished(other, events, &self.env.state),
        }
      }
      ActorMsg::CollectTimeInfo { reply } => {
        reply.send(self.env.state.manager.collect_time_info_entries());
        ControlEffects::default()
      }
      ActorMsg::IndexSizes { reply } => {
        reply.send(self.env.state.index_sizes());
        ControlEffects::default()
      }
      #[cfg(feature = "testing")]
      ActorMsg::TestingUpdate {
        files,
        directories,
        missing,
        start_time,
        scan_initial,
        done,
      } => self.control.enqueue_or_start(
        ControlOp::TestingUpdate {
          files,
          directories,
          missing,
          start_time,
          scan_initial,
          done,
        },
        &self.env,
        executor,
        &mut self.scan_sessions,
      ),
      #[cfg(feature = "testing")]
      ActorMsg::TestingScan { start_time } => {
        self.start_testing_scan(start_time);
        ControlEffects::default()
      }
      #[cfg(feature = "testing")]
      ActorMsg::TestingScanMtimesReady { start_ms, mtimes } => {
        self.apply_testing_scan(start_ms, mtimes);
        ControlEffects::default()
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
        ControlEffects::default()
      }
      #[cfg(feature = "testing")]
      ActorMsg::Inspect(inspect) => {
        inspect(&self.env.state);
        ControlEffects::default()
      }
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
        ControlEffects::default()
      }
      #[cfg(feature = "testing")]
      ActorMsg::TestingInvalidatePath { path, reply } => {
        self.env.analyzer.invalidate_path(&path);
        reply.send(());
        ControlEffects::default()
      }
      ActorMsg::Close { .. } => ControlEffects::default(),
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
    crate::spawn_boxed(Box::pin(async move {
      let Some(mtimes) = crate::run_blocking(move || {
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
    }));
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

  #[inline(never)]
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
    let effects = actor.handle_msg(msg, executor.as_ref());
    if !effects.is_empty() || actor.control.has_ready_pending() {
      actor.apply_control_effects(effects, &mut executor).await;
    }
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
