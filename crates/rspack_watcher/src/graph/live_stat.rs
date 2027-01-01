use std::sync::Arc;

use rspack_paths::InternedPath;
use rspack_util::time::current_time;

use super::{
  actor::flush_and_dispatch,
  dir_node::DirNode,
  engine::WatcherEngine,
  messages::EngineMsg,
  types::{DirId, EntryStatOutcome, LiveStatFlags, PresentEntry},
};
use crate::scan::{
  ScanMode,
  pipeline::{EntryStatCompleted, spawn_entry_stat_job},
};

pub(crate) struct ActiveStat {
  nested_watching: bool,
  pub(super) pending: Option<LiveStatFlags>,
  pub(super) affected: Option<Box<[DirId]>>,
}

impl LiveStatFlags {
  fn merge(mut self, other: Option<Self>) -> Self {
    if let Some(other) = other {
      self.appeared |= other.appeared;
      self.explicit_remove |= other.explicit_remove;
      self.injected |= other.injected;
      self.suppress_dir_events &= other.suppress_dir_events;
    }
    self
  }
}

impl DirNode {
  pub(super) fn begin_live_stat(
    &mut self,
    path: &InternedPath,
    flags: LiveStatFlags,
    affected: Option<Box<[DirId]>>,
  ) -> bool {
    if let Some(active) = self.active_stats.get_mut(path) {
      active.pending = Some(flags.merge(active.pending));
      if affected.is_some() {
        active.affected = affected;
      }
      return false;
    }
    self.active_stats.insert(
      path.clone(),
      ActiveStat {
        nested_watching: self.nested_watching,
        pending: None,
        affected,
      },
    );
    true
  }
}

impl WatcherEngine {
  pub(super) fn finish_live_stat(&mut self, completed: &EntryStatCompleted) -> Option<ActiveStat> {
    let dw = self.dirs.get_mut(completed.dir_id)?;
    let active = dw.active_stats.remove(&completed.entry_path)?;
    // A newer native observation supersedes a shared check. Keep the
    // invalidated watches for the retry even if the path reappeared.
    let superseded = active.affected.is_some()
      && !completed.flags.injected
      && active.pending.is_some_and(|next| !next.injected);
    // A file-only stat cannot resolve a context symlink after a mode switch.
    let mode_changed = self.follow_symlinks
      && active.nested_watching != dw.nested_watching
      && matches!(
        completed.outcome,
        EntryStatOutcome::Present(PresentEntry::Symlink { .. })
      );
    if superseded || mode_changed {
      self.request_stat(
        completed.dir_id,
        completed.entry_path.clone(),
        completed.flags.merge(active.pending),
        active.affected,
      );
      return None;
    }
    Some(active)
  }

  pub(crate) fn request_live_entry_stat(
    &mut self,
    dir_id: DirId,
    entry_path: InternedPath,
    appeared: bool,
  ) {
    self.request_live_entry_stat_with_flags(
      dir_id,
      entry_path,
      LiveStatFlags {
        appeared,
        ..LiveStatFlags::default()
      },
    );
  }

  pub(crate) fn request_live_entry_stat_with_flags(
    &mut self,
    dir_id: DirId,
    entry_path: InternedPath,
    flags: LiveStatFlags,
  ) {
    self.request_stat(dir_id, entry_path, flags, None);
  }

  pub(super) fn request_stat(
    &mut self,
    dir_id: DirId,
    entry_path: InternedPath,
    flags: LiveStatFlags,
    affected: Option<Box<[DirId]>>,
  ) {
    let Some(dw) = self.dirs.get_mut(dir_id) else {
      return;
    };
    if !dw.begin_live_stat(&entry_path, flags, affected) {
      return;
    }
    if flags.injected {
      self.injected.on_stat_started();
    }
    let follow_target_mtime =
      !self.follow_symlinks && !self.event_source.is_polling() && dw.has_entry_sub(&entry_path);
    let tx = self.engine_tx.clone();
    spawn_entry_stat_job(
      dir_id,
      dw.path.clone(),
      entry_path,
      flags,
      follow_target_mtime,
      self.follow_symlinks,
      dw.nested_watching,
      Arc::clone(&self.ignored),
      move |completed| tx.send(EngineMsg::EntryStatCompleted(completed)),
    );
  }
}

pub(super) fn handle_entry_stat_completed(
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
  let Some(mut active) = engine.finish_live_stat(&completed) else {
    engine.pump_next_injected();
    flush_and_dispatch(engine, on_error);
    return;
  };
  let retry_affected = if completed.flags.injected && active.pending.is_some() {
    active.affected.take()
  } else {
    None
  };
  let retry = active
    .pending
    .map(|flags| (completed.entry_path.clone(), flags));
  if matches!(completed.outcome, EntryStatOutcome::Unreadable) {
    // A failed lookup is not evidence that every descendant disappeared.
    engine.schedule_scan(dir_id, ScanMode::Incremental);
    if let Some(affected) = active.affected {
      for dir in affected {
        engine.recheck_directory(dir);
      }
    }
  } else {
    apply_entry_stat(engine, completed, active.affected);
  }
  if let Some((entry_path, next_flags)) = retry {
    engine.request_stat(dir_id, entry_path, next_flags, retry_affected);
  }
  engine.pump_next_injected();
  flush_and_dispatch(engine, on_error);
}

fn apply_entry_stat(
  engine: &mut WatcherEngine,
  completed: EntryStatCompleted,
  affected: Option<Box<[DirId]>>,
) {
  let dir_id = completed.dir_id;
  let mut events = Vec::new();
  let mut effects = Vec::new();
  let norm = crate::paths::normalize_dir_path(&completed.entry_path);
  let is_missing = completed.outcome.is_missing();
  let is_present_dir = completed.outcome.is_present_dir();
  let shared = if let Some(affected) = affected {
    engine.apply_directory_stat(
      &norm,
      &completed.outcome,
      affected,
      &mut events,
      &mut effects,
    )
  } else {
    false
  };
  if !shared
    && completed.flags.explicit_remove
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
  if !shared && is_missing {
    if engine
      .dirs
      .values()
      .any(|dw| dw.exists && (dw.path == norm || dw.path.as_path().starts_with(norm.as_path())))
    {
      engine.sweep_missing_ancestors(&norm);
    }
  } else if is_present_dir {
    engine.recover_unreadable_under(&norm);
    if !shared
      && completed.flags.explicit_remove
      && let Some(&replaced_dir_id) = engine.dir_by_path.get(&norm)
    {
      engine.recover_directory(replaced_dir_id, current_time());
    }
  }
}
