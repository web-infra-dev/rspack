use rspack_paths::InternedPath;

use super::{
  ActorEnv, ActorMsg,
  events::{ActiveEvent, CurrentStepState, EvalTarget},
  scan_session::{RecoveryScanStage, ScanSessionManager, ScanSessionPurpose, SessionStartOutcome},
};
use crate::{
  EventBatch,
  analyzer::Analyzer,
  events::{
    PresentStepReady, ReappearedSubtreePlan, RecoveryAccumulator,
    collect_absent_explicit_candidates, collect_unreadable_recovery_dirs, finalize_present_event,
    finish_ignored_file_parent_recovery, plan_reappeared_subtrees, probe_absent_candidates,
    recover_replaced_files,
  },
  watcher_manager::WatcherManager,
};

pub(super) enum NextRecoveryStep {
  NewSubdir,
  UnreadableNested,
  UnreadableNonNested,
  AbsentCheck,
  AbsentScan(Vec<InternedPath>),
  ReappearedInit,
  ReappearedNonNested,
  ReappearedNested,
  Done,
}

pub(super) struct RecoveringStep {
  pub(super) target: EvalTarget,
  pub(super) ready: PresentStepReady,
  pub(super) norm: InternedPath,
  pub(super) recovery: RecoveryAccumulator,
  pub(super) unreadable_non_nested: Vec<InternedPath>,
  pub(super) reappeared_plan: Option<ReappearedSubtreePlan>,
}

#[inline(never)]
fn run_recovery_scan<A: Analyzer>(
  env: &ActorEnv<A>,
  scan_sessions: &mut ScanSessionManager,
  event_id: u64,
  stage: RecoveryScanStage,
  dirs: Vec<InternedPath>,
  use_watch_hook: bool,
) -> Option<EventBatch> {
  match scan_sessions.start_session(
    &env.state.manager,
    env.watch_hook(),
    dirs,
    false,
    use_watch_hook,
    ScanSessionPurpose::EventRecovery { event_id, stage },
  ) {
    SessionStartOutcome::Started => None,
    SessionStartOutcome::FinishedImmediately { events, .. } => Some(events),
  }
}

#[inline(never)]
fn apply_reappeared_scan(
  manager: &WatcherManager,
  norm: &InternedPath,
  plan: Option<&ReappearedSubtreePlan>,
  recovery: &mut RecoveryAccumulator,
  mut events: EventBatch,
  nested: bool,
) {
  if let Some(plan) = plan {
    recover_replaced_files(
      manager,
      norm,
      plan.aliased_parent,
      plan.replaced_on_disk,
      &mut events,
      nested,
    );
  }
  if nested {
    recovery.record_scanned(manager, events);
  } else {
    recovery.record_reappeared_entries(manager, events);
  }
}

/// Drives recovery stages until waiting on an async scan/probe (`false`) or
/// finishing synchronously (`true`).
#[inline(never)]
pub(super) fn advance_recovery_only<A: Analyzer>(
  active: &mut ActiveEvent,
  mut stage: NextRecoveryStep,
  env: &ActorEnv<A>,
  scan_sessions: &mut ScanSessionManager,
) -> bool {
  let event_id = active.event_id;
  loop {
    let Some(CurrentStepState::Recovering(rec)) = active.current_step.as_mut() else {
      return true;
    };
    match stage {
      NextRecoveryStep::NewSubdir => {
        if rec.ready.needs_new_subdir_scan {
          let Some(events) = run_recovery_scan(
            env,
            scan_sessions,
            event_id,
            RecoveryScanStage::NewSubdir,
            vec![rec.norm.clone()],
            true,
          ) else {
            return false;
          };
          rec.recovery.record_scanned(&env.state.manager, events);
        }
        stage = NextRecoveryStep::UnreadableNested;
      }
      NextRecoveryStep::UnreadableNested => {
        if rec.ready.check_unreadable {
          let (nested, non_nested) =
            collect_unreadable_recovery_dirs(&env.state.manager, &rec.norm);
          rec.unreadable_non_nested = non_nested;
          if !nested.is_empty() {
            let Some(events) = run_recovery_scan(
              env,
              scan_sessions,
              event_id,
              RecoveryScanStage::UnreadableNested,
              nested,
              true,
            ) else {
              return false;
            };
            rec.recovery.record_scanned(&env.state.manager, events);
          }
        }
        stage = NextRecoveryStep::UnreadableNonNested;
      }
      NextRecoveryStep::UnreadableNonNested => {
        if !rec.unreadable_non_nested.is_empty() {
          let dirs = std::mem::take(&mut rec.unreadable_non_nested);
          let Some(events) = run_recovery_scan(
            env,
            scan_sessions,
            event_id,
            RecoveryScanStage::UnreadableNonNested,
            dirs,
            true,
          ) else {
            return false;
          };
          rec
            .recovery
            .record_reappeared_entries(&env.state.manager, events);
        }
        stage = NextRecoveryStep::AbsentCheck;
      }
      NextRecoveryStep::AbsentCheck => {
        if rec.ready.effective_dir {
          let candidates = collect_absent_explicit_candidates(&env.state.manager, &rec.norm);
          if !candidates.is_empty() {
            let tx = env.actor_tx.clone();
            let cancel = env.state.manager.cancel_signal();
            let handle = crate::spawn_boxed(Box::pin(async move {
              let Some(probed) =
                crate::run_blocking(move || probe_absent_candidates(candidates)).await
              else {
                return;
              };
              if !cancel.is_cancelled() {
                tx.send(ActorMsg::AbsentDirsProbed { event_id, probed });
              }
            }));
            active.job_handle = Some(handle);
            return false;
          }
        }
        stage = NextRecoveryStep::ReappearedInit;
      }
      NextRecoveryStep::AbsentScan(dirs) => {
        if !dirs.is_empty() {
          let Some(events) = run_recovery_scan(
            env,
            scan_sessions,
            event_id,
            RecoveryScanStage::AbsentScan,
            dirs,
            true,
          ) else {
            return false;
          };
          rec.recovery.record_scanned(&env.state.manager, events);
        }
        stage = NextRecoveryStep::ReappearedInit;
      }
      NextRecoveryStep::ReappearedInit => {
        if rec.ready.reappeared_dir {
          rec.reappeared_plan = Some(plan_reappeared_subtrees(
            &env.state.manager,
            &rec.norm,
            rec.ready.needs_new_subdir_scan,
            rec.ready.replaced_on_disk,
            env.event_source.as_ref(),
          ));
          stage = NextRecoveryStep::ReappearedNonNested;
        } else {
          stage = NextRecoveryStep::Done;
        }
      }
      NextRecoveryStep::ReappearedNonNested => {
        if let Some(plan) = rec.reappeared_plan.as_mut()
          && !plan.non_nested.is_empty()
        {
          let dirs = std::mem::take(&mut plan.non_nested);
          let Some(events) = run_recovery_scan(
            env,
            scan_sessions,
            event_id,
            RecoveryScanStage::ReappearedNonNested,
            dirs,
            false,
          ) else {
            return false;
          };
          apply_reappeared_scan(
            &env.state.manager,
            &rec.norm,
            rec.reappeared_plan.as_ref(),
            &mut rec.recovery,
            events,
            false,
          );
        }
        stage = NextRecoveryStep::ReappearedNested;
      }
      NextRecoveryStep::ReappearedNested => {
        if let Some(plan) = rec.reappeared_plan.as_mut()
          && !plan.nested.is_empty()
        {
          let dirs = std::mem::take(&mut plan.nested);
          let Some(events) = run_recovery_scan(
            env,
            scan_sessions,
            event_id,
            RecoveryScanStage::ReappearedNested,
            dirs,
            true,
          ) else {
            return false;
          };
          apply_reappeared_scan(
            &env.state.manager,
            &rec.norm,
            rec.reappeared_plan.as_ref(),
            &mut rec.recovery,
            events,
            true,
          );
        }
        stage = NextRecoveryStep::Done;
      }
      NextRecoveryStep::Done => {
        let Some(CurrentStepState::Recovering(rec)) = active.current_step.take() else {
          return true;
        };
        if let Some(resolved) = finalize_present_event(
          &env.state.manager,
          &env.analyzer,
          &rec.target.path,
          &rec.ready,
          rec.target.origin,
          rec.recovery,
        ) {
          active.accumulated.push(resolved);
        }
        return true;
      }
    }
  }
}

/// Returns `true` when ignored-parent recovery finished synchronously and emitted.
#[inline(never)]
pub(super) fn drive_ignored_parent_recovery<A: Analyzer>(
  active: &mut ActiveEvent,
  start_non_nested: bool,
  env: &ActorEnv<A>,
  scan_sessions: &mut ScanSessionManager,
) -> bool {
  let event_id = active.event_id;
  let Some(CurrentStepState::IgnoredParentRecovering {
    norm,
    recovery,
    plan,
  }) = active.current_step.as_mut()
  else {
    return true;
  };

  if start_non_nested && !plan.non_nested.is_empty() {
    let dirs = std::mem::take(&mut plan.non_nested);
    let Some(events) = run_recovery_scan(
      env,
      scan_sessions,
      event_id,
      RecoveryScanStage::IgnoredParentNonNested,
      dirs,
      false,
    ) else {
      return false;
    };
    apply_reappeared_scan(
      &env.state.manager,
      norm,
      Some(plan),
      recovery,
      events,
      false,
    );
  }

  if !plan.nested.is_empty() {
    let dirs = std::mem::take(&mut plan.nested);
    let Some(events) = run_recovery_scan(
      env,
      scan_sessions,
      event_id,
      RecoveryScanStage::IgnoredParentNested,
      dirs,
      true,
    ) else {
      return false;
    };
    apply_reappeared_scan(&env.state.manager, norm, Some(plan), recovery, events, true);
  }

  let Some(CurrentStepState::IgnoredParentRecovering { recovery, .. }) = active.current_step.take()
  else {
    return true;
  };
  if let Some(resolved) = finish_ignored_file_parent_recovery(recovery) {
    let _ = env.resolved_tx.send(resolved);
  }
  true
}

#[inline(never)]
pub(super) fn on_scan_finished_in_step<A: Analyzer>(
  active: &mut ActiveEvent,
  stage: RecoveryScanStage,
  events: EventBatch,
  env: &ActorEnv<A>,
  scan_sessions: &mut ScanSessionManager,
) -> Option<bool> {
  match active.current_step.as_mut()? {
    CurrentStepState::Recovering(rec) => {
      let next_stage = match stage {
        RecoveryScanStage::NewSubdir => {
          rec.recovery.record_scanned(&env.state.manager, events);
          NextRecoveryStep::UnreadableNested
        }
        RecoveryScanStage::UnreadableNested => {
          rec.recovery.record_scanned(&env.state.manager, events);
          NextRecoveryStep::UnreadableNonNested
        }
        RecoveryScanStage::UnreadableNonNested => {
          rec
            .recovery
            .record_reappeared_entries(&env.state.manager, events);
          NextRecoveryStep::AbsentCheck
        }
        RecoveryScanStage::AbsentScan => {
          rec.recovery.record_scanned(&env.state.manager, events);
          NextRecoveryStep::ReappearedInit
        }
        RecoveryScanStage::ReappearedNonNested => {
          apply_reappeared_scan(
            &env.state.manager,
            &rec.norm,
            rec.reappeared_plan.as_ref(),
            &mut rec.recovery,
            events,
            false,
          );
          NextRecoveryStep::ReappearedNested
        }
        RecoveryScanStage::ReappearedNested => {
          apply_reappeared_scan(
            &env.state.manager,
            &rec.norm,
            rec.reappeared_plan.as_ref(),
            &mut rec.recovery,
            events,
            true,
          );
          NextRecoveryStep::Done
        }
        RecoveryScanStage::IgnoredParentNonNested | RecoveryScanStage::IgnoredParentNested => {
          return None;
        }
      };
      Some(advance_recovery_only(
        active,
        next_stage,
        env,
        scan_sessions,
      ))
    }
    CurrentStepState::IgnoredParentRecovering {
      norm,
      recovery,
      plan,
    } => {
      let start_nested = match stage {
        RecoveryScanStage::IgnoredParentNonNested => {
          apply_reappeared_scan(
            &env.state.manager,
            norm,
            Some(plan),
            recovery,
            events,
            false,
          );
          true
        }
        RecoveryScanStage::IgnoredParentNested => {
          apply_reappeared_scan(&env.state.manager, norm, Some(plan), recovery, events, true);
          false
        }
        _ => return None,
      };
      if start_nested {
        if drive_ignored_parent_recovery(active, false, env, scan_sessions) {
          return Some(true);
        }
        None
      } else {
        let Some(CurrentStepState::IgnoredParentRecovering { recovery, .. }) =
          active.current_step.take()
        else {
          return None;
        };
        if let Some(resolved) = finish_ignored_file_parent_recovery(recovery) {
          let _ = env.resolved_tx.send(resolved);
        }
        Some(true)
      }
    }
    CurrentStepState::WaitingRefresh { .. } => None,
  }
}
