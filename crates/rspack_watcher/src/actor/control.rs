use std::{collections::VecDeque, sync::Arc, time::SystemTime};

use rspack_paths::{InternedPath, InternedPathMap};
use tokio::sync::oneshot;

use super::{
  ActorEnv, ActorMsg, WatchRequest,
  scan_session::{ScanSessionManager, ScanSessionPurpose, SessionStartOutcome},
  watch_sync::{map_scanned_events, spawn_demote_probe, spawn_watch_resolver, sync_event_source},
};
use crate::{
  EventAggregateHandler, EventHandler, FsEvent, ResolvedEvents, WATCHER_UNAVAILABLE,
  analyzer::Analyzer,
  executor::Executor,
  paths::{LogicalPath, TargetPathMap},
  subscriptions::{
    ActiveUpdateBatch, AttachEvent, ResolvedFileLinkUpdate, ResolvedWatchItem, SubscriptionDelta,
    SubscriptionState, apply_file_link_updates, collect_file_link_candidates,
    resolve_file_link_candidates,
  },
  watcher_manager::DemoteOutcome,
};

pub(super) enum ControlOp {
  Watch(Box<WatchRequest>),
  RefreshFileLink {
    path: InternedPath,
    is_symlink: bool,
    event_id: u64,
  },
  #[cfg(feature = "testing")]
  TestingUpdate {
    files: (Vec<InternedPath>, Vec<InternedPath>),
    directories: (Vec<InternedPath>, Vec<InternedPath>),
    missing: (Vec<InternedPath>, Vec<InternedPath>),
    start_time: SystemTime,
    scan_initial: bool,
    done: oneshot::Sender<Vec<InternedPath>>,
  },
}

enum BatchTarget {
  Watch(Box<WatchRequest>),
  #[cfg(feature = "testing")]
  Testing {
    scan_initial: bool,
    done: oneshot::Sender<Vec<InternedPath>>,
  },
}

enum ActiveControl {
  Batch {
    batch_id: u64,
    batch: ActiveUpdateBatch,
    target: BatchTarget,
    resolve_handle: Option<tokio::task::JoinHandle<()>>,
  },
  Demote {
    batch: ActiveUpdateBatch,
    deferred_prune: Vec<InternedPath>,
    target: BatchTarget,
    demote_handle: Option<tokio::task::JoinHandle<()>>,
  },
  WatchScanning,
  RefreshFileLink {
    path: InternedPath,
    event_id: u64,
    handle: Option<tokio::task::JoinHandle<()>>,
  },
  RefreshFileLinkScanning {
    event_id: u64,
  },
  #[cfg(feature = "testing")]
  TestingScanning,
}

impl ActiveControl {
  fn abort_tasks(&mut self) {
    match self {
      Self::Batch { resolve_handle, .. } => {
        if let Some(h) = resolve_handle.take() {
          h.abort();
        }
      }
      Self::Demote { demote_handle, .. } => {
        if let Some(h) = demote_handle.take() {
          h.abort();
        }
      }
      Self::RefreshFileLink { handle, .. } => {
        if let Some(h) = handle.take() {
          h.abort();
        }
      }
      Self::WatchScanning | Self::RefreshFileLinkScanning { .. } => {}
      #[cfg(feature = "testing")]
      Self::TestingScanning => {}
    }
  }
}

#[derive(Default)]
pub(super) enum RefreshAction {
  #[default]
  None,
  Finished {
    event_id: u64,
    retargeted: bool,
  },
}

pub(super) struct PendingExecStart {
  pub(super) event_aggregate_handler: Box<dyn EventAggregateHandler + Send>,
  pub(super) event_handler: Box<dyn EventHandler + Send>,
  pub(super) delta: SubscriptionDelta,
  pub(super) done: oneshot::Sender<()>,
}

#[derive(Default)]
pub(super) struct ControlEffects {
  pub(super) refresh: RefreshAction,
  pub(super) scanned_events: Vec<(FsEvent, Vec<LogicalPath>)>,
  pub(super) pending_exec: Option<PendingExecStart>,
}

impl ControlEffects {
  pub(super) fn is_empty(&self) -> bool {
    self.scanned_events.is_empty()
      && matches!(self.refresh, RefreshAction::None)
      && self.pending_exec.is_none()
  }
}

#[derive(Default)]
pub(super) struct ControlState {
  next_batch_id: u64,
  active: Option<ActiveControl>,
  pending: VecDeque<ControlOp>,
  pending_file_links: InternedPathMap<SubscriptionDelta>,
}

impl ControlState {
  pub(super) fn has_ready_pending(&self) -> bool {
    self.active.is_none() && !self.pending.is_empty()
  }
  #[inline(never)]
  pub(super) fn reject_op(op: ControlOp) {
    match op {
      ControlOp::Watch(req) => {
        req
          .event_aggregate_handler
          .on_error(rspack_error::error!("{WATCHER_UNAVAILABLE}"));
        drop(req.done);
      }
      ControlOp::RefreshFileLink { .. } => {}
      #[cfg(feature = "testing")]
      ControlOp::TestingUpdate { done, .. } => {
        let _ = done.send(Vec::new());
      }
    }
  }

  #[inline(never)]
  pub(super) fn shutdown(&mut self) {
    if let Some(mut active) = self.active.take() {
      active.abort_tasks();
      drop(active);
    }
    for op in self.pending.drain(..) {
      Self::reject_op(op);
    }
    self.pending_file_links.clear();
  }

  #[inline(never)]
  pub(super) fn enqueue_or_start<A: Analyzer>(
    &mut self,
    op: ControlOp,
    env: &ActorEnv<A>,
    executor: Option<&Executor>,
    scan_sessions: &mut ScanSessionManager,
  ) -> ControlEffects {
    if self.active.is_some() {
      self.pending.push_back(op);
      return ControlEffects::default();
    }
    self.start_op(op, env, executor, scan_sessions)
  }

  #[inline(never)]
  pub(super) fn pump_pending<A: Analyzer>(
    &mut self,
    env: &ActorEnv<A>,
    executor: Option<&Executor>,
    scan_sessions: &mut ScanSessionManager,
  ) -> ControlEffects {
    let mut combined = ControlEffects::default();
    while self.active.is_none()
      && !env.state.manager.is_closed()
      && let Some(op) = self.pending.pop_front()
    {
      let eff = self.start_op(op, env, executor, scan_sessions);
      combined.scanned_events.extend(eff.scanned_events);
      if eff.pending_exec.is_some() || !matches!(eff.refresh, RefreshAction::None) {
        combined.pending_exec = eff.pending_exec;
        combined.refresh = eff.refresh;
        break;
      }
    }
    combined
  }

  #[inline(never)]
  fn start_op<A: Analyzer>(
    &mut self,
    op: ControlOp,
    env: &ActorEnv<A>,
    executor: Option<&Executor>,
    scan_sessions: &mut ScanSessionManager,
  ) -> ControlEffects {
    match op {
      ControlOp::Watch(req) => {
        let (files, dirs, missing, start_time) = (
          req.files.clone(),
          req.directories.clone(),
          req.missing.clone(),
          req.start_time,
        );
        self.begin_batch(
          files,
          dirs,
          missing,
          start_time,
          BatchTarget::Watch(req),
          env,
          executor,
          scan_sessions,
        )
      }
      #[cfg(feature = "testing")]
      ControlOp::TestingUpdate {
        files,
        directories,
        missing,
        start_time,
        scan_initial,
        done,
      } => self.begin_batch(
        files,
        directories,
        missing,
        start_time,
        BatchTarget::Testing { scan_initial, done },
        env,
        executor,
        scan_sessions,
      ),
      ControlOp::RefreshFileLink {
        path,
        is_symlink,
        event_id,
      } => {
        let candidates = collect_file_link_candidates(&env.state, &path, is_symlink);
        if candidates.is_empty() {
          let Some(pending) = self.pending_file_links.remove(&path) else {
            return ControlEffects {
              refresh: RefreshAction::Finished {
                event_id,
                retargeted: false,
              },
              ..Default::default()
            };
          };
          env.state.reset();
          return self.finish_refresh_delta(path, event_id, pending, env, executor, scan_sessions);
        }
        let ignored = Arc::clone(&env.state.manager.ignored);
        let cancel = env.state.manager.cancel_signal();
        let tx = env.actor_tx.clone();
        let handle = crate::spawn_boxed(Box::pin(async move {
          if cancel.is_cancelled() {
            return;
          }
          let updates = resolve_file_link_candidates(candidates, ignored).await;
          if !cancel.is_cancelled() {
            tx.send(ActorMsg::FileLinkResolved { event_id, updates });
          }
        }));
        self.active = Some(ActiveControl::RefreshFileLink {
          path,
          event_id,
          handle: Some(handle),
        });
        ControlEffects::default()
      }
    }
  }

  #[inline(never)]
  #[allow(clippy::too_many_arguments)]
  fn begin_batch<A: Analyzer>(
    &mut self,
    files: (Vec<InternedPath>, Vec<InternedPath>),
    directories: (Vec<InternedPath>, Vec<InternedPath>),
    missing: (Vec<InternedPath>, Vec<InternedPath>),
    start_time: SystemTime,
    target: BatchTarget,
    env: &ActorEnv<A>,
    executor: Option<&Executor>,
    scan_sessions: &mut ScanSessionManager,
  ) -> ControlEffects {
    let (batch, pending) = env
      .state
      .begin_watch_batch(files, directories, missing, start_time);
    if pending.is_empty() {
      return self.finish_batch(batch, target, env, executor, scan_sessions);
    }
    self.next_batch_id += 1;
    let batch_id = self.next_batch_id;
    let handle = spawn_watch_resolver(batch_id, pending, &env.state, &env.actor_tx);
    self.active = Some(ActiveControl::Batch {
      batch_id,
      batch,
      target,
      resolve_handle: Some(handle),
    });
    ControlEffects::default()
  }

  #[inline(never)]
  pub(super) fn on_watch_item_ready(
    &mut self,
    batch_id: u64,
    item: ResolvedWatchItem,
    state: &SubscriptionState,
  ) {
    if let Some(ActiveControl::Batch {
      batch_id: active_id,
      batch,
      ..
    }) = &mut self.active
      && *active_id == batch_id
    {
      batch.attach_resolved_item(state, item);
    }
  }

  #[inline(never)]
  pub(super) fn on_watch_batch_done<A: Analyzer>(
    &mut self,
    batch_id: u64,
    env: &ActorEnv<A>,
    executor: Option<&Executor>,
    scan_sessions: &mut ScanSessionManager,
  ) -> ControlEffects {
    match self.active.take() {
      Some(ActiveControl::Batch {
        batch_id: active_id,
        batch,
        target,
        ..
      }) if active_id == batch_id => self.finish_batch(batch, target, env, executor, scan_sessions),
      other => {
        self.active = other;
        ControlEffects::default()
      }
    }
  }

  #[inline(never)]
  fn finish_batch<A: Analyzer>(
    &mut self,
    mut batch: ActiveUpdateBatch,
    target: BatchTarget,
    env: &ActorEnv<A>,
    executor: Option<&Executor>,
    scan_sessions: &mut ScanSessionManager,
  ) -> ControlEffects {
    let (demotes, deferred_prune) = batch.finish_before_demote(&env.state);
    if demotes.is_empty() {
      return self.after_demote(batch, deferred_prune, target, env, executor, scan_sessions);
    }
    let handle = spawn_demote_probe(demotes, &env.state, &env.actor_tx);
    self.active = Some(ActiveControl::Demote {
      batch,
      deferred_prune,
      target,
      demote_handle: Some(handle),
    });
    ControlEffects::default()
  }

  #[inline(never)]
  pub(super) fn on_prune_demote_done<A: Analyzer>(
    &mut self,
    outcomes: Vec<DemoteOutcome>,
    env: &ActorEnv<A>,
    executor: Option<&Executor>,
    scan_sessions: &mut ScanSessionManager,
  ) -> ControlEffects {
    for outcome in outcomes {
      env.state.manager.finish_prune_directory(outcome);
    }
    match self.active.take() {
      Some(ActiveControl::Demote {
        batch,
        deferred_prune,
        target,
        ..
      }) => self.after_demote(batch, deferred_prune, target, env, executor, scan_sessions),
      other => {
        self.active = other;
        ControlEffects::default()
      }
    }
  }

  #[inline(never)]
  pub(super) fn on_file_link_resolved<A: Analyzer>(
    &mut self,
    event_id: u64,
    updates: Vec<ResolvedFileLinkUpdate>,
    env: &ActorEnv<A>,
    executor: Option<&Executor>,
    scan_sessions: &mut ScanSessionManager,
  ) -> ControlEffects {
    let Some(ActiveControl::RefreshFileLink {
      path,
      event_id: active_id,
      ..
    }) = self.active.take()
    else {
      return ControlEffects::default();
    };
    if active_id != event_id {
      self.active = Some(ActiveControl::RefreshFileLink {
        path,
        event_id: active_id,
        handle: None,
      });
      return ControlEffects::default();
    }
    let delta = match apply_file_link_updates(&env.state, &path, updates) {
      Some(delta) => delta,
      None => {
        let Some(pending) = self.pending_file_links.remove(&path) else {
          return ControlEffects {
            refresh: RefreshAction::Finished {
              event_id,
              retargeted: false,
            },
            ..Default::default()
          };
        };
        env.state.reset();
        pending
      }
    };
    self.finish_refresh_delta(path, event_id, delta, env, executor, scan_sessions)
  }

  #[inline(never)]
  pub(super) fn on_scan_session_finished(
    &mut self,
    purpose: ScanSessionPurpose,
    scanned: Vec<FsEvent>,
    state: &SubscriptionState,
  ) -> ControlEffects {
    match purpose {
      ScanSessionPurpose::WatchInitial {
        done,
        deferred_prune,
        dangling_links,
      } => {
        self.active = None;
        let scanned_events = map_scanned_events(scanned, dangling_links);
        if !deferred_prune.is_empty() {
          state.manager.prune_deferred(deferred_prune);
        }
        let _ = done.send(());
        ControlEffects {
          scanned_events,
          ..Default::default()
        }
      }
      ScanSessionPurpose::RefreshFileLink { dangling_links } => {
        let event_id = match self.active.take() {
          Some(ActiveControl::RefreshFileLinkScanning { event_id }) => event_id,
          other => {
            self.active = other;
            0
          }
        };
        ControlEffects {
          refresh: RefreshAction::Finished {
            event_id,
            retargeted: true,
          },
          scanned_events: map_scanned_events(scanned, dangling_links),
          ..Default::default()
        }
      }
      #[cfg(feature = "testing")]
      ScanSessionPurpose::TestingContextScan {
        mut attach_paths,
        done,
      } => {
        self.active = None;
        attach_paths.extend(scanned.into_iter().map(|ev| ev.path));
        let _ = done.send(attach_paths);
        ControlEffects::default()
      }
      ScanSessionPurpose::EventRecovery { .. } => ControlEffects::default(),
      #[cfg(feature = "testing")]
      ScanSessionPurpose::TestingScan => ControlEffects::default(),
    }
  }

  #[inline(never)]
  fn after_demote<A: Analyzer>(
    &mut self,
    batch: ActiveUpdateBatch,
    deferred_prune: Vec<InternedPath>,
    target: BatchTarget,
    env: &ActorEnv<A>,
    executor: Option<&Executor>,
    scan_sessions: &mut ScanSessionManager,
  ) -> ControlEffects {
    let delta = batch.into_delta(deferred_prune);
    match target {
      BatchTarget::Watch(req) => {
        if let Err(err) = sync_event_source(&env.state, &env.analyzer, env.event_source.as_ref()) {
          req.event_aggregate_handler.on_error(err);
          drop(req.done);
          return ControlEffects::default();
        }
        if executor.is_some() {
          return ControlEffects {
            pending_exec: Some(PendingExecStart {
              event_aggregate_handler: req.event_aggregate_handler,
              event_handler: req.event_handler,
              delta,
              done: req.done,
            }),
            ..Default::default()
          };
        }
        self.finish_watch_after_exec(delta, req.done, env, scan_sessions)
      }
      #[cfg(feature = "testing")]
      BatchTarget::Testing { scan_initial, done } => {
        if !scan_initial {
          let _ = done.send(Vec::new());
          return ControlEffects::default();
        }
        let attach_paths: Vec<InternedPath> = delta
          .attach_events
          .into_iter()
          .map(|ev| ev.raw.path)
          .collect();
        if delta.dirs_to_scan.is_empty() {
          let _ = done.send(attach_paths);
          return ControlEffects::default();
        }
        match scan_sessions.start_session(
          &env.state.manager,
          None,
          delta.dirs_to_scan,
          true,
          false,
          ScanSessionPurpose::TestingContextScan { attach_paths, done },
        ) {
          SessionStartOutcome::Started => {
            self.active = Some(ActiveControl::TestingScanning);
          }
          SessionStartOutcome::FinishedImmediately {
            events,
            purpose:
              ScanSessionPurpose::TestingContextScan {
                mut attach_paths,
                done,
              },
          } => {
            attach_paths.extend(events.into_iter().map(|ev| ev.path));
            let _ = done.send(attach_paths);
          }
          SessionStartOutcome::FinishedImmediately { .. } => {}
        }
        ControlEffects::default()
      }
    }
  }

  #[inline(never)]
  pub(super) fn finish_watch_after_exec<A: Analyzer>(
    &mut self,
    delta: SubscriptionDelta,
    done: oneshot::Sender<()>,
    env: &ActorEnv<A>,
    scan_sessions: &mut ScanSessionManager,
  ) -> ControlEffects {
    let (dirs_to_scan, dangling_links, deferred_prune) = self.prepare_delta_followups(delta, env);
    let mut scanned_events = Vec::new();
    if !dirs_to_scan.is_empty() {
      match scan_sessions.start_session(
        &env.state.manager,
        env.watch_hook(),
        dirs_to_scan,
        true,
        true,
        ScanSessionPurpose::WatchInitial {
          done,
          deferred_prune,
          dangling_links,
        },
      ) {
        SessionStartOutcome::Started => {
          self.active = Some(ActiveControl::WatchScanning);
        }
        SessionStartOutcome::FinishedImmediately {
          events,
          purpose:
            ScanSessionPurpose::WatchInitial {
              done,
              deferred_prune,
              dangling_links,
            },
        } => {
          scanned_events = map_scanned_events(events, dangling_links);
          if !deferred_prune.is_empty() {
            env.state.manager.prune_deferred(deferred_prune);
          }
          let _ = done.send(());
        }
        SessionStartOutcome::FinishedImmediately { .. } => {}
      }
    } else {
      if !deferred_prune.is_empty() {
        env.state.manager.prune_deferred(deferred_prune);
      }
      let _ = done.send(());
    }
    ControlEffects {
      scanned_events,
      ..Default::default()
    }
  }

  #[inline(never)]
  fn finish_refresh_delta<A: Analyzer>(
    &mut self,
    path: InternedPath,
    event_id: u64,
    delta: SubscriptionDelta,
    env: &ActorEnv<A>,
    executor: Option<&Executor>,
    scan_sessions: &mut ScanSessionManager,
  ) -> ControlEffects {
    if let Err(error) = sync_event_source(&env.state, &env.analyzer, env.event_source.as_ref()) {
      self.pending_file_links.insert(path, delta);
      if let Some(exec) = executor {
        exec.report_error(error);
      }
      return ControlEffects {
        refresh: RefreshAction::Finished {
          event_id,
          retargeted: false,
        },
        ..Default::default()
      };
    }
    let (dirs_to_scan, dangling_links, deferred_prune) = self.prepare_delta_followups(delta, env);
    if !deferred_prune.is_empty() {
      env.state.manager.prune_deferred(deferred_prune);
    }
    if dirs_to_scan.is_empty() {
      return ControlEffects {
        refresh: RefreshAction::Finished {
          event_id,
          retargeted: true,
        },
        ..Default::default()
      };
    }
    match scan_sessions.start_session(
      &env.state.manager,
      env.watch_hook(),
      dirs_to_scan,
      true,
      true,
      ScanSessionPurpose::RefreshFileLink { dangling_links },
    ) {
      SessionStartOutcome::Started => {
        self.active = Some(ActiveControl::RefreshFileLinkScanning { event_id });
        ControlEffects::default()
      }
      SessionStartOutcome::FinishedImmediately {
        events,
        purpose: ScanSessionPurpose::RefreshFileLink { dangling_links },
      } => ControlEffects {
        refresh: RefreshAction::Finished {
          event_id,
          retargeted: true,
        },
        scanned_events: map_scanned_events(events, dangling_links),
        ..Default::default()
      },
      SessionStartOutcome::FinishedImmediately { .. } => ControlEffects {
        refresh: RefreshAction::Finished {
          event_id,
          retargeted: true,
        },
        ..Default::default()
      },
    }
  }

  #[inline(never)]
  fn prepare_delta_followups<A: Analyzer>(
    &mut self,
    mut delta: SubscriptionDelta,
    env: &ActorEnv<A>,
  ) -> (
    Vec<InternedPath>,
    TargetPathMap<Vec<LogicalPath>>,
    Vec<InternedPath>,
  ) {
    // A successful disk sync covers all subscriptions, including earlier failed refreshes.
    for (_, pending) in self.pending_file_links.drain() {
      delta.dangling_links.extend(pending.dangling_links);
      delta
        .dirs_to_scan
        .extend(pending.dirs_to_scan.into_iter().filter(|dir| {
          env
            .state
            .manager
            .get(dir)
            .is_some_and(|dw| dw.scan().needs_initial_scan())
        }));
    }
    for AttachEvent { dep, raw } in delta.attach_events {
      let dep = dep.into_interned();
      env.analyzer.invalidate_path(&dep);
      if raw.path != dep {
        env.analyzer.invalidate_path(&raw.path);
      }
      let _ = env.resolved_tx.send(ResolvedEvents {
        dependencies: vec![FsEvent::new(dep, raw.kind)],
        raw: vec![raw],
        recovered: Vec::new(),
        context_removal: None,
      });
    }
    let mut dangling_links = TargetPathMap::<Vec<LogicalPath>>::default();
    for (target, link) in delta.dangling_links {
      dangling_links.entry(target).or_default().push(link);
    }
    (delta.dirs_to_scan, dangling_links, delta.deferred_prune)
  }
}
