use rspack_paths::InternedPath;
use rspack_util::time::current_time;
use smallvec::SmallVec;

use super::{
  actor::flush_and_dispatch,
  engine::WatcherEngine,
  types::{DirId, LiveStatFlags},
};
use crate::{
  FsEventKind,
  paths::{normalize_dir_path, os_dir_path},
  time::probe_directory,
};

fn has_watched_dir_at_or_below(engine: &WatcherEngine, norm: &InternedPath, exists: bool) -> bool {
  engine.dirs.iter().any(|(id, dw)| {
    (dw.path == *norm || dw.path.as_path().starts_with(norm.as_path()))
      && (dw.exists == exists || (!exists && engine.unreadable_dirs.contains(&id)))
  })
}

fn should_skip_parent_entry_stat(engine: &WatcherEngine, parent_id: DirId) -> bool {
  engine
    .dirs
    .get(parent_id)
    .is_none_or(|dw| !dw.nested_watching && !dw.has_any_non_guard_sub(&engine.subs))
}

fn apply_parent_missing(
  live_parents: &[DirId],
  entry_path: &InternedPath,
  engine: &mut WatcherEngine,
) {
  let mut events = Vec::new();
  let mut effects = Vec::new();
  for &parent_id in live_parents {
    if let Some(parent_dw) = engine.dirs.get_mut(parent_id) {
      parent_dw.set_missing(entry_path, false, &mut events, &mut effects);
    }
  }
  engine.dispatch_queue.extend(events);
  engine.apply_effects(effects);
}

fn recover_absent_dirs_under(
  norm: &InternedPath,
  include_unreadable: bool,
  engine: &mut WatcherEngine,
  now: u64,
) {
  let mut absent: Vec<(usize, DirId)> = engine
    .dirs
    .iter()
    .filter(|(id, dw)| {
      !dw.exists
        && (include_unreadable || !engine.unreadable_dirs.contains(id))
        && (dw.path == *norm || dw.path.as_path().starts_with(norm.as_path()))
    })
    .map(|(id, dw)| (dw.path.as_str().len(), id))
    .collect();
  absent.sort_by_key(|(len, _)| *len);
  for (_, dir_id) in absent {
    let Some(dir_path) = engine
      .dirs
      .get(dir_id)
      .filter(|dw| !dw.exists)
      .map(|dw| dw.path.clone())
    else {
      continue;
    };
    if probe_directory(os_dir_path(&dir_path).as_ref()).0 {
      engine.recover_directory(dir_id, now);
    }
  }
}

/// Synchronously decides whether an incoming parent entry event removes or
/// recovers any watched `DirNode` at or below `entry_path`.
///
/// Returns `true` when lifecycle transitions were handled synchronously and
/// `dir_id` has no non-guard reason to run an extra async entry stat.
pub(crate) fn sync_watched_dir_lifecycle_on_entry(
  dir_id: DirId,
  entry_path: &InternedPath,
  engine: &mut WatcherEngine,
  on_error: &mut dyn FnMut(rspack_error::Error),
) -> bool {
  let norm = normalize_dir_path(entry_path);
  let has_absent_or_unreadable = has_watched_dir_at_or_below(engine, &norm, false);
  let has_existing = has_watched_dir_at_or_below(engine, &norm, true);
  if !has_absent_or_unreadable && !has_existing {
    return false;
  }
  let (norm_is_dir, _, _) = probe_directory(os_dir_path(&norm).as_ref());
  let handled = if has_absent_or_unreadable && norm_is_dir {
    recover_absent_dirs_under(&norm, false, engine, current_time());
    engine.recover_unreadable_under(&norm);
    flush_and_dispatch(engine, on_error);
    true
  } else if has_existing && !norm_is_dir {
    engine.sweep_missing_ancestors(&norm);
    apply_parent_missing(&[dir_id], entry_path, engine);
    flush_and_dispatch(engine, on_error);
    true
  } else {
    false
  };
  handled && should_skip_parent_entry_stat(engine, dir_id)
}

/// Coordinates a remove/rename notification across both `parent_dirs` and
/// `self_dirs`, updating watched directory lifecycles synchronously while
/// keeping async `entry_stat` + `ignored` filtering for non-guard parent entries.
pub(crate) fn handle_path_removed(
  event_path: InternedPath,
  filename: Option<String>,
  kind: FsEventKind,
  parent_dirs: SmallVec<[DirId; 2]>,
  self_dirs: SmallVec<[DirId; 1]>,
  engine: &mut WatcherEngine,
  on_error: &mut dyn FnMut(rspack_error::Error),
) {
  let norm = normalize_dir_path(&event_path);
  if !self_dirs.is_empty() {
    engine.event_source.invalidate_watch_path(&norm);
  }
  let live_parents: SmallVec<[DirId; 2]> = parent_dirs
    .into_iter()
    .filter(|&id| engine.dirs.contains_key(id))
    .collect();
  let has_watched_dir = has_watched_dir_at_or_below(engine, &norm, true);
  let mut handled_watched_dirs = false;
  if kind == FsEventKind::Remove && !live_parents.is_empty() && has_watched_dir {
    let (norm_is_dir, _, _) = probe_directory(os_dir_path(&norm).as_ref());
    if !norm_is_dir {
      engine.sweep_missing_ancestors(&norm);
      apply_parent_missing(&live_parents, &event_path, engine);
      flush_and_dispatch(engine, on_error);
    } else {
      engine.sweep_existing_subtree(&norm, false);
      apply_parent_missing(&live_parents, &event_path, engine);
      flush_and_dispatch(engine, on_error);
      recover_absent_dirs_under(&norm, true, engine, current_time());
      engine.recover_unreadable_under(&norm);
      flush_and_dispatch(engine, on_error);
    }
    handled_watched_dirs = true;
  } else if kind != FsEventKind::Remove && !live_parents.is_empty() {
    let has_absent_or_unreadable = has_watched_dir_at_or_below(engine, &norm, false);
    if has_absent_or_unreadable || has_watched_dir {
      let (norm_is_dir, _, _) = probe_directory(os_dir_path(&norm).as_ref());
      if has_absent_or_unreadable && norm_is_dir {
        recover_absent_dirs_under(&norm, false, engine, current_time());
        engine.recover_unreadable_under(&norm);
        flush_and_dispatch(engine, on_error);
        handled_watched_dirs = true;
      } else if has_watched_dir && !norm_is_dir {
        engine.sweep_missing_ancestors(&norm);
        apply_parent_missing(&live_parents, &event_path, engine);
        flush_and_dispatch(engine, on_error);
        handled_watched_dirs = true;
      }
    }
  }

  if let Some(name) = filename {
    let appeared = kind == FsEventKind::Create;
    let explicit_remove = kind == FsEventKind::Remove;
    for &parent_id in &live_parents {
      if handled_watched_dirs && should_skip_parent_entry_stat(engine, parent_id) {
        continue;
      }
      let Some(parent_dw) = engine.dirs.get(parent_id) else {
        continue;
      };
      let entry_path = InternedPath::from(parent_dw.path.join(&name));
      let skip_initial_sibling = parent_dw.scan.is_initial()
        && !parent_dw.nested_watching
        && !parent_dw.has_entry_sub(&entry_path);
      if !skip_initial_sibling {
        engine.request_live_entry_stat_with_flags(
          parent_id,
          entry_path,
          LiveStatFlags {
            appeared,
            explicit_remove,
            injected: false,
            suppress_dir_events: false,
          },
        );
      }
    }
  }

  let mut candidate_self_dirs: Vec<(usize, DirId)> = self_dirs
    .into_iter()
    .filter_map(|dir_id| {
      let dw = engine.dirs.get(dir_id)?;
      if handled_watched_dirs && (dw.path == norm || dw.path.as_path().starts_with(norm.as_path()))
      {
        return None;
      }
      Some((dw.path.as_str().len(), dir_id))
    })
    .collect();
  candidate_self_dirs.sort_by_key(|(len, _)| *len);
  let mut handled_roots: Vec<InternedPath> = Vec::new();
  for (_, dir_id) in candidate_self_dirs {
    let Some(dir_path) = engine.dirs.get(dir_id).map(|dw| dw.path.clone()) else {
      continue;
    };
    if handled_roots
      .iter()
      .any(|root| dir_path.as_path().starts_with(root.as_path()))
    {
      continue;
    }
    handled_roots.push(dir_path);
    handle_dir_self_removed(dir_id, engine, on_error);
  }
}

pub(crate) fn handle_dir_self_removed(
  dir_id: DirId,
  engine: &mut WatcherEngine,
  on_error: &mut dyn FnMut(rspack_error::Error),
) {
  let Some(dw) = engine.dirs.get_mut(dir_id) else {
    return;
  };
  let dir_path = dw.path.clone();
  let (is_dir, is_symlink_dir, _) = probe_directory(os_dir_path(&dir_path).as_ref());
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
