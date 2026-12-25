use std::{sync::Arc, time::Duration};

use rspack_paths::InternedPath;
use rspack_util::time::current_time;
use tokio::sync::{mpsc, oneshot, watch};

use super::{
  engine::WatcherEngine,
  messages::{EngineMsg, WeakEngineTx},
  time_info::collect_time_info_draft,
  types::{DirId, ScanOutcome, SubConsumer},
};
use crate::{
  FsWatcherOptions, ResolvedEvents, WATCHER_UNAVAILABLE,
  event_source::{NativeEventSource, OsEvent, WatchEventSource, poll::PollEventSource},
  executor::Executor,
  ignored::IgnoredMatcher,
  scan::{
    ScanMode,
    pipeline::{EntryStatCompleted, ScanCompleted, ScanRequest},
  },
};

pub(crate) fn spawn_engine_thread(
  options: &FsWatcherOptions,
  ignored: Arc<IgnoredMatcher>,
  mut executor: Executor,
  engine_tx: WeakEngineTx,
  mut engine_rx: mpsc::UnboundedReceiver<EngineMsg>,
  resolved_tx: mpsc::UnboundedSender<ResolvedEvents>,
  closed_tx: watch::Sender<bool>,
) -> std::thread::JoinHandle<()> {
  let follow_symlinks = options.follow_symlinks;
  let event_source: Box<dyn WatchEventSource> = match options.poll_interval.filter(|&ms| ms > 0) {
    Some(interval_ms) => Box::new(PollEventSource::new(
      Duration::from_millis(u64::from(interval_ms)),
      engine_tx.clone(),
    )),
    None => {
      let sink_tx = engine_tx.clone();
      let sink = Arc::new(move |ev: OsEvent| {
        sink_tx.send(EngineMsg::Os(ev));
      });
      Box::new(NativeEventSource::new(sink))
    }
  };

  std::thread::Builder::new()
    .name("rspack-fs-watcher".to_string())
    .spawn(move || {
      let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(8)
        .enable_all()
        .build()
        .expect("create watcher runtime");

      let close_dones = runtime.block_on(async move {
        let mut engine = WatcherEngine::new(
          ignored,
          follow_symlinks,
          event_source,
          engine_tx,
          resolved_tx,
        );
        let mut close_dones = Vec::new();
        let mut pending_handlers: Option<PendingWatchHandlers> = None;
        while let Some(msg) = engine_rx.recv().await {
          dispatch_message(
            msg,
            &mut engine,
            &mut executor,
            &mut pending_handlers,
            &mut close_dones,
          )
          .await;
          if engine.closed {
            engine_rx.close();
            for queued in engine.pending_control_ops.drain(..) {
              reject_or_collect_close(queued, &mut close_dones);
            }
            while let Ok(rem) = engine_rx.try_recv() {
              reject_or_collect_close(rem, &mut close_dones);
            }
            break;
          }
        }
        if !engine.closed {
          close_engine(&mut engine, &mut executor).await;
        }
        close_dones
      });

      // Drop runtime before notifying waiters so spawned tasks and callbacks
      // (such as IgnoredMatcher) are released once close().await resolves.
      drop(runtime);
      let _ = closed_tx.send(true);
      for done in close_dones {
        let _ = done.send(Ok(()));
      }
    })
    .expect("spawn watcher thread")
}

fn reject_or_collect_close(
  msg: EngineMsg,
  close_dones: &mut Vec<oneshot::Sender<rspack_error::Result<()>>>,
) {
  match msg {
    EngineMsg::Watch {
      aggregate_handler,
      done,
      ..
    } => {
      aggregate_handler.on_error(rspack_error::error!("{WATCHER_UNAVAILABLE}"));
      drop(done);
    }
    EngineMsg::Close { done } => close_dones.push(done),
    _ => {}
  }
}

type PendingWatchHandlers = (
  u64,
  Box<dyn crate::EventAggregateHandler + Send>,
  Box<dyn crate::EventHandler + Send>,
);

async fn dispatch_message(
  msg: EngineMsg,
  engine: &mut WatcherEngine,
  executor: &mut Executor,
  pending_handlers: &mut Option<PendingWatchHandlers>,
  close_dones: &mut Vec<oneshot::Sender<rspack_error::Result<()>>>,
) {
  match msg {
    msg @ EngineMsg::Close { .. } => {
      engine.active_watch_batch = None;
      pending_handlers.take();
      handle_control_op(msg, engine, executor, pending_handlers, close_dones).await;
    }
    msg @ EngineMsg::Watch { .. } => {
      if engine.active_watch_batch.is_some() {
        engine.pending_control_ops.push_back(msg);
      } else {
        handle_control_op(msg, engine, executor, pending_handlers, close_dones).await;
      }
    }
    EngineMsg::WatchItemReady { batch_id, item } => {
      engine.on_watch_item_ready(batch_id, item);
    }
    EngineMsg::WatchBatchDone {
      batch_id,
      rebinds,
      hop_updates,
      ignored_demote_paths,
      done,
    } => {
      let events =
        engine.on_watch_batch_done(batch_id, rebinds, hop_updates, ignored_demote_paths, done);
      if let Some((pending_id, aggregate_handler, event_handler)) = pending_handlers.take() {
        if pending_id == batch_id {
          commit_watch_batch(engine, executor, aggregate_handler, event_handler, events).await;
        } else {
          *pending_handlers = Some((pending_id, aggregate_handler, event_handler));
          engine.deferred_batch_scans = None;
          engine.flush_waiting_watch_dones();
        }
      } else {
        engine.deferred_batch_scans = None;
        engine.flush_waiting_watch_dones();
      }
      while !engine.closed
        && engine.active_watch_batch.is_none()
        && let Some(queued) = engine.pending_control_ops.pop_front()
      {
        handle_control_op(queued, engine, executor, pending_handlers, close_dones).await;
      }
    }
    other => {
      let on_error = &mut |err| executor.report_error(err);
      handle_runtime_msg(other, engine, on_error);
    }
  }
}

pub(crate) fn handle_runtime_msg(
  msg: EngineMsg,
  engine: &mut WatcherEngine,
  on_error: &mut dyn FnMut(rspack_error::Error),
) {
  match msg {
    EngineMsg::WatchItemReady { batch_id, item } => {
      engine.on_watch_item_ready(batch_id, item);
    }
    EngineMsg::WatchBatchDone {
      batch_id,
      rebinds,
      hop_updates,
      ignored_demote_paths,
      done,
    } => {
      let events =
        engine.on_watch_batch_done(batch_id, rebinds, hop_updates, ignored_demote_paths, done);
      engine.emit_resolved_if_any(events);
      engine.flush_deferred_batch_scans();
      if let Err(errs) = engine.event_source.flush_plan() {
        report_external_watch_errors(engine, errs, on_error);
      }
    }
    EngineMsg::TriggerInjected { path, kind } => {
      if !engine.closed {
        engine.handle_trigger_injected(path, kind);
        flush_and_dispatch(engine, on_error);
      }
    }
    EngineMsg::InjectedResolved {
      path,
      physical,
      kind,
      ignored,
    } => {
      if !engine.closed {
        engine.on_injected_resolved(path, physical, kind, ignored);
        flush_and_dispatch(engine, on_error);
      }
    }
    EngineMsg::CollectTimeInfo { reply } => {
      reply.send(collect_time_info_draft(engine));
    }
    EngineMsg::IndexSizes { reply } => {
      let files_sum = engine.dirs.values().map(|dw| dw.files.len()).sum();
      let logical_len =
        engine.logical_files.len() + engine.logical_dirs.len() + engine.logical_missing.len();
      reply.send((files_sum, logical_len));
    }
    EngineMsg::Os(os_event) => handle_os_event(os_event, engine, on_error),
    EngineMsg::EntryStatCompleted(completed) => {
      handle_entry_stat_completed(completed, engine, on_error);
    }
    EngineMsg::DirSelfRemoved {
      dir_id,
      captured_watch,
    } => {
      if !engine.closed
        && engine
          .dirs
          .get(dir_id)
          .is_some_and(|dw| dw.os_watch == captured_watch)
      {
        handle_dir_self_removed(dir_id, engine, on_error);
      }
    }
    EngineMsg::ScanCompleted(completed) => {
      handle_scan_completed(completed, engine, on_error);
    }
    EngineMsg::ParentChecked {
      child_id,
      is_dir,
      is_missing,
    } => {
      if !engine.closed {
        if is_dir {
          engine.recover_directory(child_id, current_time());
          flush_and_dispatch(engine, on_error);
        } else if is_missing
          && let Some(parent_id) = engine
            .dirs
            .get(child_id)
            .and_then(|d| d.parent_guard)
            .and_then(|sub_id| engine.subs.get(sub_id))
            .map(|sub| sub.dir)
        {
          engine.schedule_scan(parent_id, ScanMode::Incremental);
        }
      }
    }
    EngineMsg::PollTick { dir_id } => {
      if !engine.closed
        && engine
          .dirs
          .get(dir_id)
          .is_some_and(|dw| dw.exists && dw.os_watch.is_some())
      {
        engine.schedule_scan(dir_id, ScanMode::Incremental);
      }
    }
    #[cfg(feature = "testing")]
    EngineMsg::Inspect(inspector) => inspector(engine),
    #[cfg(feature = "testing")]
    EngineMsg::InspectMut(inspector) => inspector(engine),
    EngineMsg::Watch { .. } | EngineMsg::Close { .. } => {}
  }
  engine.flush_waiting_watch_dones();
}

async fn handle_control_op(
  msg: EngineMsg,
  engine: &mut WatcherEngine,
  executor: &mut Executor,
  pending_handlers: &mut Option<PendingWatchHandlers>,
  close_dones: &mut Vec<oneshot::Sender<rspack_error::Result<()>>>,
) {
  match msg {
    EngineMsg::Watch {
      aggregate_handler,
      done,
      ..
    } if engine.closed => {
      aggregate_handler.on_error(rspack_error::error!("{WATCHER_UNAVAILABLE}"));
      drop(done);
    }
    EngineMsg::Watch {
      files,
      directories,
      missing,
      start_time,
      aggregate_handler,
      event_handler,
      done,
    } => {
      executor.detach_handlers().await;
      let events = engine.start_watch_batch(files, directories, missing, start_time, done);
      if let Some(batch) = &engine.active_watch_batch {
        *pending_handlers = Some((batch.batch_id, aggregate_handler, event_handler));
      } else {
        commit_watch_batch(engine, executor, aggregate_handler, event_handler, events).await;
      }
    }
    EngineMsg::Close { done } => {
      close_engine(engine, executor).await;
      close_dones.push(done);
    }
    EngineMsg::TriggerInjected { .. }
    | EngineMsg::CollectTimeInfo { .. }
    | EngineMsg::IndexSizes { .. }
    | EngineMsg::Os(_)
    | EngineMsg::WatchItemReady { .. }
    | EngineMsg::WatchBatchDone { .. }
    | EngineMsg::InjectedResolved { .. }
    | EngineMsg::EntryStatCompleted(_)
    | EngineMsg::DirSelfRemoved { .. }
    | EngineMsg::ScanCompleted(_)
    | EngineMsg::ParentChecked { .. }
    | EngineMsg::PollTick { .. } => {}
    #[cfg(feature = "testing")]
    EngineMsg::Inspect(_) | EngineMsg::InspectMut(_) => {}
  }
}

async fn close_engine(engine: &mut WatcherEngine, executor: &mut Executor) {
  if engine.closed {
    return;
  }
  engine.closed = true;
  engine.injected.clear();
  engine.scan_scheduler.clear();
  engine.deferred_batch_scans = None;
  for (_, dw) in &mut engine.dirs {
    dw.scan.cancel();
  }
  engine.event_source.close();
  executor.close().await;
  for wait_done in engine.waiting_watch_dones.drain(..) {
    let _ = wait_done.send(());
  }
}

fn handle_os_event(
  os_event: OsEvent,
  engine: &mut WatcherEngine,
  on_error: &mut dyn FnMut(rspack_error::Error),
) {
  if engine.closed {
    return;
  }
  match os_event {
    OsEvent::Entry {
      dir_id,
      filename,
      kind,
      appeared,
    } => match filename {
      Some(name) => {
        let Some((entry_path, skip_initial_sibling)) = engine.dirs.get(dir_id).map(|dw| {
          let entry_path = InternedPath::from(dw.path.join(&name));
          let skip = dw.scan.is_initial() && !dw.nested_watching && !dw.has_entry_sub(&entry_path);
          (entry_path, skip)
        }) else {
          return;
        };
        if skip_initial_sibling {
          return;
        }
        let explicit_remove = kind == crate::FsEventKind::Remove;
        engine.request_live_entry_stat_with_flags(
          dir_id,
          entry_path,
          super::types::LiveStatFlags {
            appeared,
            explicit_remove,
            injected: false,
            suppress_dir_events: false,
          },
        );
      }
      None => {
        let Some(dw) = engine.dirs.get_mut(dir_id) else {
          return;
        };
        let dir_path = dw.path.clone();
        if kind == crate::FsEventKind::Remove {
          dispatch_dir_self_removed(dir_id, engine, on_error);
        } else if kind == crate::FsEventKind::Change {
          let notify_dir = dw.exists && dw.nested_watching;
          if notify_dir {
            if let Some(m) = crate::time::disk_mtime(&dir_path) {
              crate::time::mtime_accuracy(m);
            }
            dw.scan.record_live_update(&dir_path);
            engine
              .dispatch_queue
              .push_back(super::types::DirEvent::DirChanged {
                dir: dir_id,
                item: dir_path.clone(),
                safe_time: current_time(),
                initial: false,
                kind: super::types::ChangeKind::Change,
              });
          }
          engine.recover_unreadable_under(&dir_path);
          if notify_dir {
            flush_and_dispatch(engine, on_error);
          } else if let Err(errs) = engine.event_source.flush_plan() {
            report_external_watch_errors(engine, errs, on_error);
          }
        } else {
          engine.schedule_scan(dir_id, ScanMode::Incremental);
        }
      }
    },
    OsEvent::DirSelfRemoved {
      dir_id,
      event_path,
      parent_explicit_remove,
    } => {
      let norm_event = crate::paths::normalize_dir_path(&event_path);
      let coordinated_by_parent = parent_explicit_remove
        && engine.dirs.get(dir_id).is_some_and(|dw| {
          dw.path == norm_event || dw.path.as_path().starts_with(norm_event.as_path())
        })
        && crate::paths::owner_path(&norm_event)
          .and_then(|parent_path| engine.dir_by_path.get(&parent_path).copied())
          .and_then(|parent_id| engine.dirs.get(parent_id))
          .is_some_and(|parent_dw| parent_dw.has_pending_explicit_remove(&norm_event));
      if coordinated_by_parent {
        return;
      }
      dispatch_dir_self_removed(dir_id, engine, on_error);
    }
    OsEvent::DirError { dir_id, gone } => {
      if gone {
        let mut events = Vec::new();
        let mut effects = Vec::new();
        if let Some(dw) = engine.dirs.get_mut(dir_id) {
          dw.on_directory_removed(true, &mut events, &mut effects);
        }
        engine.dispatch_queue.extend(events);
        engine.apply_effects(effects);
      } else {
        engine.enter_absent_state(dir_id, false);
      }
      flush_and_dispatch(engine, on_error);
    }
    OsEvent::PathInvalidated(path) => {
      engine.event_source.invalidate_watch_path(&path);
    }
    OsEvent::RescanDirs(dir_ids) => {
      for dir_id in dir_ids {
        engine.schedule_scan(dir_id, ScanMode::Incremental);
      }
    }
    OsEvent::RescanAll => {
      let dir_ids: Vec<DirId> = engine.dirs.keys().collect();
      for dir_id in dir_ids {
        engine.schedule_scan(dir_id, ScanMode::Incremental);
      }
    }
  }
}

fn dispatch_dir_self_removed(
  dir_id: DirId,
  engine: &mut WatcherEngine,
  on_error: &mut dyn FnMut(rspack_error::Error),
) {
  let Some(dw) = engine.dirs.get(dir_id) else {
    return;
  };
  let dir_path = dw.path.clone();
  let captured_watch = dw.os_watch;
  if engine.ignored.is_async() {
    let ignored = Arc::clone(&engine.ignored);
    let tx = engine.engine_tx.clone();
    super::spawn_detached(async move {
      let _ = ignored.is_ignored(dir_path.as_str()).await;
      tx.send(EngineMsg::DirSelfRemoved {
        dir_id,
        captured_watch,
      });
    });
  } else {
    handle_dir_self_removed(dir_id, engine, on_error);
  }
}

fn handle_dir_self_removed(
  dir_id: DirId,
  engine: &mut WatcherEngine,
  on_error: &mut dyn FnMut(rspack_error::Error),
) {
  let Some(dw) = engine.dirs.get_mut(dir_id) else {
    return;
  };
  let dir_path = dw.path.clone();
  let (is_dir, is_symlink_dir, _) =
    crate::time::probe_directory(crate::paths::os_dir_path(&dir_path).as_ref());
  if !is_dir {
    let mut events = Vec::new();
    let mut effects = Vec::new();
    if dw.exists {
      dw.on_directory_removed(true, &mut events, &mut effects);
    }
    if let Some(parent_path) = crate::paths::owner_path(&dir_path)
      && let Some(&parent_id) = engine.dir_by_path.get(&parent_path)
      && let Some(parent_dw) = engine.dirs.get_mut(parent_id)
    {
      parent_dw.set_missing(&dir_path, false, &mut events, &mut effects);
    }
    effects.push(super::types::DirEffect::SweepMissingAncestors { start: dir_path });
    engine.dispatch_queue.extend(events);
    engine.apply_effects(effects);
    flush_and_dispatch(engine, on_error);
  } else {
    engine.refresh_replaced_dir_subtree(dir_id, is_symlink_dir);
    flush_and_dispatch(engine, on_error);
  }
}

fn handle_entry_stat_completed(
  completed: EntryStatCompleted,
  engine: &mut WatcherEngine,
  on_error: &mut dyn FnMut(rspack_error::Error),
) {
  if completed.flags.injected {
    engine.injected.on_stat_finished();
  }
  if engine.closed {
    return;
  }
  let dir_id = completed.dir_id;
  let (recheck, next_flags) = {
    let Some(dw) = engine.dirs.get_mut(dir_id) else {
      engine.pump_next_injected();
      flush_and_dispatch(engine, on_error);
      return;
    };
    let stat = dw
      .active_stats
      .remove(&completed.entry_path)
      .unwrap_or_default();
    (stat.recheck, stat.next_flags)
  };
  let mut events = Vec::new();
  let mut effects = Vec::new();
  let norm = crate::paths::normalize_dir_path(&completed.entry_path);
  let is_missing = completed.outcome.is_missing();
  let is_present_dir_or_symlink = completed.outcome.is_present_dir_or_symlink();
  if completed.flags.explicit_remove
    && !is_missing
    && engine
      .dirs
      .values()
      .any(|dw| dw.exists && (dw.path == norm || dw.path.as_path().starts_with(norm.as_path())))
  {
    engine.sweep_existing_subtree(&norm, false);
    if let Some(dw) = engine.dirs.get_mut(dir_id) {
      dw.set_missing(&completed.entry_path, false, &mut events, &mut effects);
    }
    if completed.flags.suppress_dir_events {
      events.retain(|ev| !matches!(ev, super::types::DirEvent::DirChanged { .. }));
    }
    engine.dispatch_queue.extend(std::mem::take(&mut events));
    engine.apply_effects(std::mem::take(&mut effects));
    let resolved = engine.drain_dispatch();
    engine.emit_resolved_if_any(resolved);
  } else if is_missing
    && engine
      .dirs
      .values()
      .any(|dw| dw.exists && (dw.path == norm || dw.path.as_path().starts_with(norm.as_path())))
  {
    engine.sweep_missing_ancestors(&norm);
  }
  if let Some(dw) = engine.dirs.get_mut(dir_id) {
    dw.apply_live_stat(
      &completed.entry_path,
      completed.outcome,
      completed.flags,
      engine.follow_symlinks,
      &engine.subs,
      &mut events,
      &mut effects,
    );
  }
  if completed.flags.suppress_dir_events {
    events.retain(|ev| !matches!(ev, super::types::DirEvent::DirChanged { .. }));
  }
  engine.dispatch_queue.extend(events);
  engine.apply_effects(effects);
  if recheck {
    engine.request_live_entry_stat_with_flags(dir_id, completed.entry_path.clone(), next_flags);
  }
  if !is_missing && is_present_dir_or_symlink {
    if completed.flags.explicit_remove
      && let Some(&replaced_dir_id) = engine.dir_by_path.get(&norm)
    {
      engine.recover_directory(replaced_dir_id, current_time());
    }
    engine.recover_unreadable_under(&norm);
  }
  engine.pump_next_injected();
  flush_and_dispatch(engine, on_error);
  if !recheck
    && let Some(guarded_children) = engine.dirs.get(dir_id).map(|dw| {
      let mut children = Vec::new();
      for sub_id in dw
        .entry_subs
        .get(&norm)
        .into_iter()
        .chain(
          (completed.entry_path != norm)
            .then(|| dw.entry_subs.get(&completed.entry_path))
            .flatten(),
        )
        .flatten()
      {
        if let Some(sub) = engine.subs.get(*sub_id)
          && sub.is_active()
          && let SubConsumer::ParentGuard { child_dir } = sub.consumer
        {
          children.push(child_dir);
        }
      }
      children
    })
    && !guarded_children.is_empty()
  {
    for child_dir in guarded_children {
      engine.sync_parent_guard(child_dir);
    }
    flush_and_dispatch(engine, on_error);
  }
}

pub(crate) fn handle_scan_completed(
  completed: ScanCompleted,
  engine: &mut WatcherEngine,
  on_error: &mut dyn FnMut(rspack_error::Error),
) {
  engine.scan_scheduler.on_finished();
  if engine.closed {
    return;
  }
  let dir_id = completed.dir_id;
  if !engine
    .dirs
    .get(dir_id)
    .is_some_and(|dw| dw.scan.matches_id(completed.scan_id))
  {
    return;
  }
  if matches!(completed.outcome, ScanOutcome::Aborted) {
    let restart = engine
      .dirs
      .get_mut(dir_id)
      .and_then(|dw| dw.scan.finish(completed.scan_id, !engine.closed));
    if let Some(restart) = restart {
      if let Some(dw) = engine.dirs.get(dir_id) {
        let req = ScanRequest {
          dir_id,
          dir_path: dw.path.clone(),
          scan_id: restart.scan_id,
          mode: restart.mode,
          nested_watching: dw.nested_watching,
          watched_entries: dw.watched_entry_paths(),
          real_chain: dw.real_chain.clone(),
        };
        engine.scan_scheduler.enqueue(req);
      }
    } else {
      engine.event_source.on_scan_finished(dir_id);
    }
    return;
  }
  if let Some(restart_mode) = engine
    .dirs
    .get(dir_id)
    .and_then(|dw| dw.scan.restart_mode(completed.mode))
  {
    if let Some(dw) = engine.dirs.get_mut(dir_id) {
      let next_scan_id = dw.scan.begin();
      let req = ScanRequest {
        dir_id,
        dir_path: dw.path.clone(),
        scan_id: next_scan_id,
        mode: restart_mode,
        nested_watching: dw.nested_watching,
        watched_entries: dw.watched_entry_paths(),
        real_chain: dw.real_chain.clone(),
      };
      engine.scan_scheduler.enqueue(req);
    }
    return;
  }
  let mut events = Vec::new();
  let mut effects = Vec::new();
  let mut recovered_on_scan = false;
  let mut scan_succeeded = false;
  let has_unreadable_entries = matches!(
    &completed.outcome,
    ScanOutcome::Entries { entries, .. }
      if entries
        .iter()
        .any(|item| matches!(item.kind, super::types::ScannedItemKind::Unreadable))
  );
  let was_unreadable = if matches!(completed.outcome, ScanOutcome::Entries { .. }) {
    if has_unreadable_entries {
      engine.set_dir_unreadable(dir_id, true);
      false
    } else {
      engine.set_dir_unreadable(dir_id, false)
    }
  } else {
    false
  };
  if let Some(dw) = engine.dirs.get_mut(dir_id) {
    let was_exists = dw.exists;
    match completed.outcome {
      ScanOutcome::Aborted => unreachable!(),
      ScanOutcome::Unreadable { gone } => {
        dw.on_scan_unreadable(completed.mode, gone, &mut events, &mut effects);
      }
      ScanOutcome::Entries { dir_mtime, entries } => {
        scan_succeeded = true;
        dw.apply_scan_entries(
          completed.mode,
          dir_mtime,
          entries,
          engine.follow_symlinks,
          was_unreadable,
          &mut events,
          &mut effects,
        );
        if !was_exists && dw.exists {
          let (is_dir, is_symlink_dir, _) =
            crate::time::probe_directory(crate::paths::os_dir_path(&dw.path).as_ref());
          if is_dir {
            dw.is_symlink_dir = is_symlink_dir;
          }
          if dw.os_watch.is_none() {
            let os_id = engine.event_source.acquire(dir_id, dw.path.clone());
            dw.os_watch = Some(os_id);
          }
          recovered_on_scan = true;
        }
      }
    }
  }
  if recovered_on_scan {
    engine.sync_parent_guard(dir_id);
  }
  engine.dispatch_queue.extend(events);
  engine.apply_effects(effects);
  if scan_succeeded
    && !engine.unreadable_dirs.is_empty()
    && let Some(dir_path) = engine.dirs.get(dir_id).map(|dw| dw.path.clone())
  {
    engine.recover_unreadable_children(&dir_path);
  }
  flush_and_dispatch(engine, on_error);

  let restart = engine
    .dirs
    .get_mut(dir_id)
    .and_then(|dw| dw.scan.finish(completed.scan_id, !engine.closed));
  if let Some(restart) = restart {
    if let Some(dw) = engine.dirs.get(dir_id) {
      let req = ScanRequest {
        dir_id,
        dir_path: dw.path.clone(),
        scan_id: restart.scan_id,
        mode: restart.mode,
        nested_watching: dw.nested_watching,
        watched_entries: dw.watched_entry_paths(),
        real_chain: dw.real_chain.clone(),
      };
      engine.scan_scheduler.enqueue(req);
    }
  } else {
    engine.event_source.on_scan_finished(dir_id);
  }
}

fn flush_and_dispatch(engine: &mut WatcherEngine, on_error: &mut dyn FnMut(rspack_error::Error)) {
  let events = engine.drain_dispatch();
  engine.emit_resolved_if_any(events);
  if let Err(errs) = engine.event_source.flush_plan() {
    report_external_watch_errors(engine, errs, on_error);
  }
}

async fn commit_watch_batch(
  engine: &mut WatcherEngine,
  executor: &mut Executor,
  aggregate_handler: Box<dyn crate::EventAggregateHandler + Send>,
  event_handler: Box<dyn crate::EventHandler + Send>,
  events: Option<ResolvedEvents>,
) {
  if let Err(errs) = engine.event_source.flush_plan()
    && let Some(err) = first_external_watch_error(engine, errs)
  {
    aggregate_handler.on_error(err);
  }
  executor
    .wait_for_execute(aggregate_handler, event_handler)
    .await;
  engine.emit_resolved_if_any(events);
  engine.flush_deferred_batch_scans();
  engine.flush_waiting_watch_dones();
}

fn first_external_watch_error(
  engine: &WatcherEngine,
  errs: Vec<(DirId, rspack_error::Error)>,
) -> Option<rspack_error::Error> {
  errs.into_iter().find_map(|(dir_id, err)| {
    engine
      .dirs
      .get(dir_id)
      .is_some_and(|dw| dw.has_any_external_sub(&engine.subs))
      .then_some(err)
  })
}

fn report_external_watch_errors(
  engine: &WatcherEngine,
  errs: Vec<(DirId, rspack_error::Error)>,
  on_error: &mut dyn FnMut(rspack_error::Error),
) {
  if let Some(err) = first_external_watch_error(engine, errs) {
    on_error(err);
  }
}
