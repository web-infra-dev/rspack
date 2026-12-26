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

fn recover_replaced_dirs(dirs: &[DirId], engine: &mut WatcherEngine, now: u64) {
  for &dir_id in dirs {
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

fn has_existing_watched_dir_at_or_below(
  engine: &WatcherEngine,
  entry_norm: &InternedPath,
  self_dirs: &[DirId],
) -> bool {
  engine
    .dir_by_path
    .get(entry_norm)
    .and_then(|&id| engine.dirs.get(id))
    .is_some_and(|dw| dw.exists)
    || self_dirs.iter().any(|&dir_id| {
      engine.dirs.get(dir_id).is_some_and(|dw| {
        dw.exists && (dw.path == *entry_norm || dw.path.as_path().starts_with(entry_norm.as_path()))
      })
    })
}

/// Coordinates a remove notification that targets watched directories across
/// each logical `parent_dirs` entry and `self_dirs`, using synchronous fs probing
/// only for those affected watched directories while keeping async `entry_stat`
/// + `ignored` filtering for non-guard parent entries.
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
  engine.event_source.invalidate_watch_path(&norm);
  let live_parents: SmallVec<[DirId; 2]> = parent_dirs
    .into_iter()
    .filter(|&id| engine.dirs.contains_key(id))
    .collect();
  let mut handled_norms: SmallVec<[InternedPath; 2]> = SmallVec::new();

  if let Some(name) = filename {
    let explicit_remove = kind == FsEventKind::Remove;
    for &parent_id in &live_parents {
      let Some(entry_path) = engine
        .dirs
        .get(parent_id)
        .map(|parent_dw| InternedPath::from(parent_dw.path.join(&name)))
      else {
        continue;
      };
      let entry_norm = normalize_dir_path(&entry_path);
      let handled_for_parent = if explicit_remove
        && has_existing_watched_dir_at_or_below(engine, &entry_norm, &self_dirs)
      {
        if !handled_norms.contains(&entry_norm) {
          if entry_norm != norm {
            engine.event_source.invalidate_watch_path(&entry_norm);
          }
          let (entry_is_dir, _, _) = probe_directory(os_dir_path(&entry_norm).as_ref());
          if !entry_is_dir {
            engine.sweep_missing_ancestors(&entry_norm);
            apply_parent_missing(&[parent_id], &entry_path, engine);
            flush_and_dispatch(engine, on_error);
          } else {
            let swept = engine.sweep_existing_subtree(&entry_norm, false);
            apply_parent_missing(&[parent_id], &entry_path, engine);
            flush_and_dispatch(engine, on_error);
            recover_replaced_dirs(&swept, engine, current_time());
            engine.recover_unreadable_under(&entry_norm);
            flush_and_dispatch(engine, on_error);
          }
          handled_norms.push(entry_norm.clone());
        }
        true
      } else if explicit_remove && handled_norms.contains(&entry_norm) {
        apply_parent_missing(&[parent_id], &entry_path, engine);
        flush_and_dispatch(engine, on_error);
        true
      } else {
        false
      };

      if handled_for_parent && should_skip_parent_entry_stat(engine, parent_id) {
        continue;
      }
      let Some(parent_dw) = engine.dirs.get(parent_id) else {
        continue;
      };
      let skip_initial_sibling = parent_dw.scan.is_initial()
        && !parent_dw.nested_watching
        && !parent_dw.has_entry_sub(&entry_path);
      if !skip_initial_sibling {
        engine.request_live_entry_stat_with_flags(
          parent_id,
          entry_path,
          LiveStatFlags {
            appeared: false,
            explicit_remove,
            injected: false,
            suppress_dir_events: false,
            skip_dir_sweep: handled_for_parent,
          },
        );
      }
    }
  }

  let mut candidate_self_dirs: Vec<(usize, DirId)> = self_dirs
    .into_iter()
    .filter_map(|dir_id| {
      let dw = engine.dirs.get(dir_id)?;
      if handled_norms
        .iter()
        .any(|h| dw.path == *h || dw.path.as_path().starts_with(h.as_path()))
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
