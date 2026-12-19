use std::{collections::VecDeque, sync::Arc};

use rspack_paths::InternedPath;

use super::{
  ActorEnv, ActorMsg,
  control::ControlOp,
  recovery::{
    NextRecoveryStep, RecoveringStep, advance_recovery_only, drive_ignored_parent_recovery,
    on_scan_finished_in_step,
  },
  scan_session::{RecoveryScanStage, ScanSessionManager},
};
use crate::{
  EventBatch, FsEvent, FsEventKind, ResolvedEvents,
  analyzer::Analyzer,
  events::{
    ClassifiedEvent, EventOrigin, PresentEntry, ProbedAbsentDir, ReappearedSubtreePlan,
    RecoveryAccumulator, apply_ignored_file_parent_remove, apply_present_after_refresh,
    apply_present_before_refresh, apply_remove_classified, build_entry_stat_request,
    classify_stat_outcome, is_ignored_file_parent_candidate, is_relevant_disk_event,
    maybe_invalidate_removed_dir_before_stat, merge_resolved, needs_file_link_refresh,
    plan_ignored_file_parent_recovery, reattach_absent_explicit_dirs,
  },
  paths::{LogicalPath, normalize_dir_path},
  scan::pipeline::{
    EntryStatOutcome, EventStatCompleted, EventStatOutcome, EventStatRequest, spawn_entry_stat_job,
    spawn_injected_resolve_job,
  },
};

pub(super) enum QueuedEvent {
  Disk {
    event: FsEvent,
    appeared: bool,
  },
  Injected {
    path: InternedPath,
    kind: FsEventKind,
  },
  Scan {
    event: FsEvent,
    retargeted_links: Vec<LogicalPath>,
  },
}

pub(super) struct EvalTarget {
  pub(super) path: InternedPath,
  pub(super) kind: FsEventKind,
  pub(super) origin: EventOrigin,
  pub(super) retargeted_links: Vec<LogicalPath>,
}

struct PendingEvalStep {
  target: EvalTarget,
  outcome: EntryStatOutcome,
}

pub(super) enum CurrentStepState {
  WaitingRefresh {
    target: EvalTarget,
    effective_kind: FsEventKind,
    replaced_on_disk: bool,
    entry: PresentEntry,
  },
  Recovering(RecoveringStep),
  IgnoredParentRecovering {
    norm: InternedPath,
    recovery: RecoveryAccumulator,
    plan: ReappearedSubtreePlan,
  },
}

pub(super) struct ActiveEvent {
  pub(super) event_id: u64,
  primary_path: InternedPath,
  primary_kind: FsEventKind,
  primary_origin: EventOrigin,
  retargeted_links: Vec<LogicalPath>,
  check_ignored_file_parent: bool,
  physical_path: Option<InternedPath>,
  pub(super) job_handle: Option<tokio::task::JoinHandle<()>>,
  steps: VecDeque<PendingEvalStep>,
  pub(super) current_step: Option<CurrentStepState>,
  pub(super) accumulated: Vec<ResolvedEvents>,
}

impl ActiveEvent {
  fn new(
    event_id: u64,
    primary_path: InternedPath,
    primary_kind: FsEventKind,
    primary_origin: EventOrigin,
    retargeted_links: Vec<LogicalPath>,
    check_ignored_file_parent: bool,
    job_handle: tokio::task::JoinHandle<()>,
  ) -> Self {
    Self {
      event_id,
      primary_path,
      primary_kind,
      primary_origin,
      retargeted_links,
      check_ignored_file_parent,
      physical_path: None,
      job_handle: Some(job_handle),
      steps: VecDeque::new(),
      current_step: None,
      accumulated: Vec::new(),
    }
  }

  fn abort_job(&mut self) {
    if let Some(handle) = self.job_handle.take() {
      handle.abort();
    }
  }
}

#[derive(Default)]
pub(super) struct EventQueueState {
  next_event_id: u64,
  pending: VecDeque<QueuedEvent>,
  active: Option<ActiveEvent>,
}

impl EventQueueState {
  #[inline(never)]
  pub(super) fn shutdown(&mut self) {
    self.pending.clear();
    if let Some(mut active) = self.active.take() {
      active.abort_job();
    }
  }

  #[inline(never)]
  pub(super) fn enqueue_and_pump<A: Analyzer>(&mut self, queued: QueuedEvent, env: &ActorEnv<A>) {
    self.pending.push_back(queued);
    self.pump(env);
  }

  #[inline(never)]
  pub(super) fn enqueue_many_and_pump<A: Analyzer>(
    &mut self,
    items: impl IntoIterator<Item = QueuedEvent>,
    env: &ActorEnv<A>,
  ) {
    self.pending.extend(items);
    self.pump(env);
  }

  #[inline(never)]
  fn pump<A: Analyzer>(&mut self, env: &ActorEnv<A>) {
    while self.active.is_none() && !env.state.manager.is_closed() {
      let Some(next) = self.pending.pop_front() else {
        break;
      };
      if let Some(active) = self.start_queued_event(next, env) {
        self.active = Some(active);
        break;
      }
    }
  }

  #[inline(never)]
  fn spawn_stat_for_event<A: Analyzer>(
    env: &ActorEnv<A>,
    req: EventStatRequest,
  ) -> tokio::task::JoinHandle<()> {
    let tx = env.actor_tx.clone();
    spawn_entry_stat_job(
      req,
      Arc::clone(&env.state.manager.ignored),
      env.state.manager.cancel_signal(),
      move |completed| {
        tx.send(ActorMsg::EventStatCompleted(Box::new(completed)));
      },
    )
  }

  #[inline(never)]
  fn start_queued_event<A: Analyzer>(
    &mut self,
    queued: QueuedEvent,
    env: &ActorEnv<A>,
  ) -> Option<ActiveEvent> {
    let manager = &env.state.manager;
    self.next_event_id += 1;
    let event_id = self.next_event_id;

    match queued {
      QueuedEvent::Disk { event, appeared } => {
        let origin = EventOrigin::Disk { appeared };
        let stat_primary = is_relevant_disk_event(manager, &event.path);
        let aliases = if manager.follow_symlinks {
          manager.links.aliases(&event.path)
        } else {
          Vec::new()
        };
        let check_ignored_file_parent =
          is_ignored_file_parent_candidate(manager, &event.path, event.kind, appeared);
        if !stat_primary && aliases.is_empty() && !check_ignored_file_parent {
          return None;
        }
        maybe_invalidate_removed_dir_before_stat(
          manager,
          &event.path,
          event.kind,
          origin,
          env.event_source.as_ref(),
        );
        let req = EventStatRequest {
          event_id,
          event_kind: event.kind,
          is_scan: false,
          check_primary_ignored: true,
          check_ignored_file_parent,
          stat_primary,
          primary_stat: build_entry_stat_request(manager, &event.path, origin),
          context_aliases: aliases
            .into_iter()
            .map(|alias| build_entry_stat_request(manager, &alias, EventOrigin::Linked(None)))
            .collect(),
          extra_stat: None,
        };
        let handle = Self::spawn_stat_for_event(env, req);
        Some(ActiveEvent::new(
          event_id,
          event.path,
          event.kind,
          origin,
          Vec::new(),
          check_ignored_file_parent,
          handle,
        ))
      }
      QueuedEvent::Scan {
        event,
        retargeted_links,
      } => {
        let origin = EventOrigin::Scan;
        let req = EventStatRequest {
          event_id,
          event_kind: event.kind,
          is_scan: true,
          check_primary_ignored: false,
          check_ignored_file_parent: false,
          stat_primary: true,
          primary_stat: build_entry_stat_request(manager, &event.path, origin),
          context_aliases: Vec::new(),
          extra_stat: None,
        };
        let handle = Self::spawn_stat_for_event(env, req);
        Some(ActiveEvent::new(
          event_id,
          event.path,
          event.kind,
          origin,
          retargeted_links,
          false,
          handle,
        ))
      }
      QueuedEvent::Injected { path, kind } => {
        let origin = EventOrigin::Injected;
        let handle = if manager.follow_symlinks {
          let tx = env.actor_tx.clone();
          spawn_injected_resolve_job(
            path.clone(),
            true,
            Arc::clone(&manager.ignored),
            manager.cancel_signal(),
            move |ignored, physical| {
              tx.send(ActorMsg::InjectedResolved {
                event_id,
                ignored,
                physical,
              });
            },
          )
        } else {
          let req = EventStatRequest {
            event_id,
            event_kind: kind,
            is_scan: false,
            check_primary_ignored: true,
            check_ignored_file_parent: false,
            stat_primary: true,
            primary_stat: build_entry_stat_request(manager, &path, origin),
            context_aliases: Vec::new(),
            extra_stat: None,
          };
          Self::spawn_stat_for_event(env, req)
        };
        Some(ActiveEvent::new(
          event_id,
          path,
          kind,
          origin,
          Vec::new(),
          false,
          handle,
        ))
      }
    }
  }

  #[inline(never)]
  pub(super) fn on_injected_resolved<A: Analyzer>(
    &mut self,
    event_id: u64,
    ignored: bool,
    physical: Option<InternedPath>,
    env: &ActorEnv<A>,
  ) {
    let Some(active) = self.active.as_mut() else {
      return;
    };
    if active.event_id != event_id || env.state.manager.is_closed() {
      return;
    }
    active.job_handle = None;
    if ignored {
      self.active = None;
      self.pump(env);
      return;
    }
    if let Some(phys) = &physical {
      env.analyzer.invalidate_path(phys);
    }
    let manager = &env.state.manager;
    active.physical_path = physical.clone();
    let extra_stat = physical
      .as_ref()
      .map(|phys| build_entry_stat_request(manager, phys, EventOrigin::Injected));
    let req = EventStatRequest {
      event_id,
      event_kind: active.primary_kind,
      is_scan: false,
      check_primary_ignored: false,
      check_ignored_file_parent: false,
      stat_primary: true,
      primary_stat: build_entry_stat_request(manager, &active.primary_path, active.primary_origin),
      context_aliases: Vec::new(),
      extra_stat,
    };
    active.job_handle = Some(Self::spawn_stat_for_event(env, req));
  }

  #[inline(never)]
  pub(super) fn on_stat_completed<A: Analyzer>(
    &mut self,
    completed: EventStatCompleted,
    env: &ActorEnv<A>,
    scan_sessions: &mut ScanSessionManager,
  ) -> Option<ControlOp> {
    let active = self.active.as_mut()?;
    if active.event_id != completed.event_id || env.state.manager.is_closed() {
      return None;
    }
    active.job_handle = None;

    match completed.outcome {
      EventStatOutcome::Ignored { is_dir } => {
        if !active.check_ignored_file_parent {
          self.active = None;
          self.pump(env);
          return None;
        }
        if !is_dir {
          if let Some(resolved) = apply_ignored_file_parent_remove(
            &env.state.manager,
            &active.primary_path,
            active.primary_kind,
            env.event_source.as_ref(),
          ) {
            let _ = env.resolved_tx.send(resolved);
          }
          self.active = None;
          self.pump(env);
          return None;
        }
        let plan = plan_ignored_file_parent_recovery(
          &env.state.manager,
          &active.primary_path,
          active.primary_kind,
          env.event_source.as_ref(),
        );
        let norm = normalize_dir_path(&active.primary_path);
        active.current_step = Some(CurrentStepState::IgnoredParentRecovering {
          norm,
          recovery: RecoveryAccumulator::default(),
          plan,
        });
        if drive_ignored_parent_recovery(active, true, env, scan_sessions) {
          self.active = None;
          self.pump(env);
        }
        None
      }
      EventStatOutcome::Evaluated {
        primary,
        alias_mtime,
        aliases,
        extra,
      } => {
        if let Some(outcome) = primary {
          let retargeted_links = std::mem::take(&mut active.retargeted_links);
          active.steps.push_back(PendingEvalStep {
            target: EvalTarget {
              path: active.primary_path.clone(),
              kind: active.primary_kind,
              origin: active.primary_origin,
              retargeted_links,
            },
            outcome,
          });
        }
        if let Some(mtime) = alias_mtime {
          for linked in aliases {
            active.steps.push_back(PendingEvalStep {
              target: EvalTarget {
                path: linked.alias,
                kind: FsEventKind::Change,
                origin: EventOrigin::Linked(mtime),
                retargeted_links: Vec::new(),
              },
              outcome: linked.outcome,
            });
          }
        }
        if let (Some(phys), Some(outcome)) = (active.physical_path.clone(), extra) {
          active.steps.push_back(PendingEvalStep {
            target: EvalTarget {
              path: phys,
              kind: active.primary_kind,
              origin: EventOrigin::Injected,
              retargeted_links: Vec::new(),
            },
            outcome,
          });
        }
        self.process_next_step(env, scan_sessions)
      }
    }
  }

  #[inline(never)]
  pub(super) fn on_refresh_file_link_done<A: Analyzer>(
    &mut self,
    event_id: u64,
    retargeted: bool,
    env: &ActorEnv<A>,
    scan_sessions: &mut ScanSessionManager,
  ) -> Option<ControlOp> {
    if env.state.manager.is_closed() {
      return None;
    }
    let active = self.active.as_mut()?;
    if active.event_id != event_id {
      return None;
    }
    let Some(CurrentStepState::WaitingRefresh {
      target,
      effective_kind,
      replaced_on_disk,
      entry,
    }) = active.current_step.take()
    else {
      return None;
    };
    if self.start_present_recovery(
      target,
      effective_kind,
      replaced_on_disk,
      entry,
      retargeted,
      env,
      scan_sessions,
    ) {
      self.process_next_step(env, scan_sessions)
    } else {
      None
    }
  }

  #[inline(never)]
  pub(super) fn on_absent_dirs_probed<A: Analyzer>(
    &mut self,
    event_id: u64,
    probed: Vec<ProbedAbsentDir>,
    env: &ActorEnv<A>,
    scan_sessions: &mut ScanSessionManager,
  ) -> Option<ControlOp> {
    let active = self.active.as_mut()?;
    if active.event_id != event_id || env.state.manager.is_closed() {
      return None;
    }
    active.job_handle = None;
    let ready_dirs = reattach_absent_explicit_dirs(&env.state.manager, probed);
    if advance_recovery_only(
      active,
      NextRecoveryStep::AbsentScan(ready_dirs),
      env,
      scan_sessions,
    ) {
      self.process_next_step(env, scan_sessions)
    } else {
      None
    }
  }

  #[inline(never)]
  pub(super) fn on_recovery_scan_finished<A: Analyzer>(
    &mut self,
    event_id: u64,
    stage: RecoveryScanStage,
    events: EventBatch,
    env: &ActorEnv<A>,
    scan_sessions: &mut ScanSessionManager,
  ) -> Option<ControlOp> {
    let active = self.active.as_mut()?;
    if active.event_id != event_id || env.state.manager.is_closed() {
      return None;
    }
    let is_ignored_parent = matches!(
      active.current_step,
      Some(CurrentStepState::IgnoredParentRecovering { .. })
    );
    let done = on_scan_finished_in_step(active, stage, events, env, scan_sessions)?;
    if !done {
      return None;
    }
    if is_ignored_parent {
      self.active = None;
      self.pump(env);
      None
    } else {
      self.process_next_step(env, scan_sessions)
    }
  }

  #[inline(never)]
  fn process_next_step<A: Analyzer>(
    &mut self,
    env: &ActorEnv<A>,
    scan_sessions: &mut ScanSessionManager,
  ) -> Option<ControlOp> {
    loop {
      let step = {
        let active = self.active.as_mut()?;
        match active.steps.pop_front() {
          Some(step) => step,
          None => {
            let accumulated = std::mem::take(&mut active.accumulated);
            if let Some(merged) = merge_resolved(accumulated.into_iter()) {
              let _ = env.resolved_tx.send(merged);
            }
            self.active = None;
            self.pump(env);
            return None;
          }
        }
      };

      let PendingEvalStep { target, outcome } = step;
      let initial_missing =
        target.origin.explicit_remove(target.kind) && matches!(target.origin, EventOrigin::Scan);
      let Some(classified) = classify_stat_outcome(
        &env.state.manager,
        &target.path,
        target.kind,
        target.origin,
        initial_missing,
        outcome,
      ) else {
        continue;
      };

      match classified {
        ClassifiedEvent::Remove { missing_ancestors } => {
          if let Some(resolved) = apply_remove_classified(
            &env.state.manager,
            &env.analyzer,
            &target.path,
            target.origin,
            initial_missing,
            &missing_ancestors,
            &target.retargeted_links,
          ) && let Some(active) = self.active.as_mut()
          {
            active.accumulated.push(resolved);
          }
        }
        ClassifiedEvent::Present {
          kind: effective_kind,
          replaced_on_disk,
          entry,
          file_link,
        } => {
          let explicit_remove = target.origin.explicit_remove(target.kind);
          apply_present_before_refresh(
            &env.state.manager,
            &target.path,
            target.origin,
            explicit_remove,
            entry.is_symlink,
            file_link,
            env.event_source.as_ref(),
          );
          let appeared = target.origin.appeared(target.kind);
          if env.event_source.is_some()
            && needs_file_link_refresh(
              &env.state.manager,
              &target.path,
              entry.is_symlink,
              appeared,
              replaced_on_disk,
              target.origin,
            )
          {
            let active = self.active.as_mut()?;
            let refresh_path = target.path.clone();
            let is_symlink = entry.is_symlink;
            let event_id = active.event_id;
            active.current_step = Some(CurrentStepState::WaitingRefresh {
              target,
              effective_kind,
              replaced_on_disk,
              entry,
            });
            return Some(ControlOp::RefreshFileLink {
              path: refresh_path,
              is_symlink,
              event_id,
            });
          }
          if !self.start_present_recovery(
            target,
            effective_kind,
            replaced_on_disk,
            entry,
            false,
            env,
            scan_sessions,
          ) {
            return None;
          }
        }
      }
    }
  }

  #[inline(never)]
  #[allow(clippy::too_many_arguments)]
  fn start_present_recovery<A: Analyzer>(
    &mut self,
    target: EvalTarget,
    effective_kind: FsEventKind,
    replaced_on_disk: bool,
    entry: PresentEntry,
    retargeted: bool,
    env: &ActorEnv<A>,
    scan_sessions: &mut ScanSessionManager,
  ) -> bool {
    let appeared = target.origin.appeared(target.kind);
    let Some(ready) = apply_present_after_refresh(
      &env.state.manager,
      &target.path,
      &entry,
      effective_kind,
      replaced_on_disk,
      target.origin,
      appeared,
      retargeted,
    ) else {
      return true;
    };
    let norm = normalize_dir_path(&target.path);
    let Some(active) = self.active.as_mut() else {
      return true;
    };
    active.current_step = Some(CurrentStepState::Recovering(RecoveringStep {
      target,
      ready,
      norm,
      recovery: RecoveryAccumulator::default(),
      unreadable_non_nested: Vec::new(),
      reappeared_plan: None,
    }));
    advance_recovery_only(active, NextRecoveryStep::NewSubdir, env, scan_sessions)
  }
}
