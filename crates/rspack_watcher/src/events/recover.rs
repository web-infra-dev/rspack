use std::{sync::Arc, time::UNIX_EPOCH};

use rspack_paths::{InternedPath, InternedPathSet};

use super::associations::{
  PresentPathKind, UniqueEvents, collect_present_associations, collect_scanned_discoveries,
};
use crate::{
  EventBatch, FsEvent, FsEventKind,
  event_source::SharedEventSource,
  graph::DirGraph,
  paths::{normalize_dir_path, os_dir_path, owner_path},
  scan::{DirWatchHook, scan_directory_tree},
  time::metadata_mtime,
  watcher_manager::WatcherManager,
};

#[derive(Default)]
pub(super) struct RecoveryAccumulator {
  pub(super) recovered: UniqueEvents,
  pub(super) dependencies: EventBatch,
}

impl RecoveryAccumulator {
  fn record_scanned(&mut self, manager: &WatcherManager, scanned: EventBatch) {
    collect_scanned_discoveries(
      manager,
      scanned,
      &mut self.recovered,
      &mut self.dependencies,
    );
  }

  fn record_reappeared_entries(&mut self, manager: &WatcherManager, scanned: EventBatch) {
    for ev in scanned {
      let ev_kind = if ev.kind == FsEventKind::Change
        && owner_path(&ev.path).is_some_and(|owner_dir| {
          let graph = manager.lock_graph();
          graph.get_dir(&owner_dir).is_some_and(|dw| {
            dw.has_missing(&graph.subs, &ev.path) && !dw.has_file(&graph.subs, &ev.path)
          })
        }) {
        FsEventKind::Create
      } else {
        ev.kind
      };
      let assoc = collect_present_associations(
        manager,
        &ev.path,
        &normalize_dir_path(&ev.path),
        PresentPathKind::FILE,
        ev_kind,
        None,
      );
      if !assoc.dependencies.is_empty() {
        self.recovered.extend(assoc.raw);
        self.dependencies.extend(assoc.dependencies);
      }
    }
  }
}

pub(super) async fn scan_new_subdir(
  manager: &Arc<WatcherManager>,
  norm: &InternedPath,
  event_source: Option<&SharedEventSource>,
  acc: &mut RecoveryAccumulator,
) {
  let watch_hook = event_source.map(|es| es.as_ref() as &dyn DirWatchHook);
  let scanned = scan_directory_tree(manager, vec![norm.clone()], false, watch_hook).await;
  acc.record_scanned(manager, scanned);
}

/// Recover any absent explicit directories at or below `norm` (e.g. parent
/// directory moved back into place, or explicit directory symlink appeared).
/// O(1) when `absent_dirs` is empty. Returns whether `norm` itself was attempted.
pub(super) async fn recover_absent_explicit_dirs(
  manager: &Arc<WatcherManager>,
  norm: &InternedPath,
  event_source: Option<&SharedEventSource>,
  acc: &mut RecoveryAccumulator,
) -> bool {
  let candidates: Vec<InternedPath> = {
    let graph = manager.lock_graph();
    if graph.absent_dirs.is_empty() {
      return false;
    }
    graph
      .absent_dirs
      .iter()
      .filter_map(|&id| graph.dirs.get(id))
      .map(|dw| dw.path.clone())
      .filter(|candidate| candidate == norm || candidate.starts_with(norm))
      .collect()
  };
  let recovered_dirs: Vec<InternedPath> = candidates
    .into_iter()
    .filter(|candidate| os_dir_path(candidate).is_dir())
    .collect();
  let mut attempted_self = false;
  for dir in recovered_dirs {
    if manager.is_closed() {
      break;
    }
    attempted_self |= dir == *norm;
    if !reattach_absent_explicit_dir(manager, &dir) {
      continue;
    }
    let watch_hook = event_source.map(|es| es.as_ref() as &dyn DirWatchHook);
    let scanned = scan_directory_tree(manager, vec![dir], false, watch_hook).await;
    acc.record_scanned(manager, scanned);
  }
  attempted_self
}

/// Retry watching and scanning a directory whose previous scan failed while it
/// remained on disk (such as `EACCES` on a `0o111` directory) when a direct
/// live event (e.g. `chmod` restoring permissions) arrives for that directory.
pub(super) async fn recover_unreadable_directory(
  manager: &Arc<WatcherManager>,
  norm: &InternedPath,
  event_source: Option<&SharedEventSource>,
  acc: &mut RecoveryAccumulator,
) {
  let Some(is_nested) = ({
    let graph = manager.lock_graph();
    graph
      .get_dir(norm)
      .filter(|dw| {
        !dw.exists_on_disk
          && (dw.nested_watching
            || dw.has_explicit_directory_sub(&graph.subs)
            || dw.has_any_entry_subscriber(&graph.subs))
      })
      .map(|dw| dw.nested_watching)
  }) else {
    return;
  };
  let watch_hook = event_source.map(|es| es.as_ref() as &dyn DirWatchHook);
  let scanned = scan_directory_tree(manager, vec![norm.clone()], false, watch_hook).await;
  if is_nested {
    acc.record_scanned(manager, scanned);
  } else {
    acc.record_reappeared_entries(manager, scanned);
  }
}

fn reattach_absent_explicit_dir(manager: &WatcherManager, dir: &InternedPath) -> bool {
  let dir_lstat = std::fs::symlink_metadata(os_dir_path(dir).as_ref()).ok();
  let dir_is_symlink = dir_lstat
    .as_ref()
    .is_some_and(|meta| meta.file_type().is_symlink());

  let mut graph = manager.lock_graph();
  let Some(dir_id) = graph.get_dir_id(dir) else {
    return false;
  };
  if !graph.dirs[dir_id].has_explicit_directory_sub(&graph.subs) {
    return false;
  }
  graph.absent_dirs.remove(&dir_id);
  let mut linked_parent = false;
  if !dir_is_symlink
    && let Some(parent) = owner_path(dir)
    && let Some(parent_id) = graph.get_dir_id(&parent)
    && graph.dirs[parent_id].nested_watching
  {
    let birthtime = dir_lstat
      .as_ref()
      .and_then(|meta| meta.created().or_else(|_| meta.modified()).ok())
      .unwrap_or(UNIX_EPOCH);
    let mtime = dir_lstat.as_ref().and_then(metadata_mtime);
    let has_entry_sub = {
      let DirGraph { dirs, subs, .. } = &*graph;
      dirs[parent_id].has_entry_sub(subs, dir)
    };
    graph.dirs[parent_id].set_directory(dir, birthtime, mtime, false, has_entry_sub);
    graph.dirs[parent_id].scan_mut().record_live_update(dir);
    graph.attach_nested_child(parent_id, dir, 0);
    linked_parent = true;
  }
  if let Some(dw) = graph.dirs.get_mut(dir_id) {
    if !linked_parent {
      dw.mark_exists_on_disk(true);
    }
    dw.is_symlink_dir = dir_is_symlink;
  } else {
    return false;
  }
  if dir_is_symlink && !graph.follow_symlinks {
    graph.attach_parent_guard(dir_id, false);
  } else {
    let mut closed = Vec::new();
    graph.maybe_release_parent_guard(dir_id, &mut closed);
    graph.close_subs(closed);
  }
  true
}

/// If a directory moved or appeared into place, recover watched non-nested
/// and nested directories below it by re-scanning their entries.
pub(super) async fn recover_reappeared_subtrees(
  manager: &Arc<WatcherManager>,
  norm: &InternedPath,
  already_scanned_new_subdir: bool,
  replaced_on_disk: bool,
  event_source: Option<&SharedEventSource>,
  acc: &mut RecoveryAccumulator,
) {
  let (aliased_parent, candidate_dirs, nested_candidates) = {
    let graph = manager.lock_graph();
    let aliased_parent = graph.follow_symlinks
      && graph
        .get_dir(norm)
        .is_some_and(|dw| dw.aliased_files(&graph.subs).next().is_some());
    let candidate_dirs: Vec<InternedPath> = graph
      .dirs
      .values()
      .filter(|dw| {
        !dw.nested_watching
          && (dw.has_explicit_directory_sub(&graph.subs)
            || dw.has_any_entry_subscriber(&graph.subs))
          && (dw.path == *norm || dw.path.starts_with(norm))
      })
      .map(|dw| dw.path.clone())
      .collect();
    let nested_candidates: Vec<InternedPath> = if already_scanned_new_subdir {
      Vec::new()
    } else {
      graph
        .dirs
        .values()
        .filter(|dw| dw.nested_watching && (dw.path == *norm || dw.path.starts_with(norm)))
        .map(|dw| dw.path.clone())
        .collect()
    };
    (aliased_parent, candidate_dirs, nested_candidates)
  };

  let recover_replaced_files = |scanned: &mut EventBatch, nested: bool| {
    if !aliased_parent || !replaced_on_disk {
      return;
    }
    let graph = manager.lock_graph();
    if let Some(dw) = graph.get_dir(norm)
      && dw.nested_watching == nested
    {
      let reported: InternedPathSet = scanned.iter().map(|ev| ev.path.clone()).collect();
      for path in dw.aliased_files(&graph.subs) {
        if !reported.contains(path) && dw.files.get(path).is_some_and(|rec| rec.time.is_some()) {
          scanned.push(FsEvent::new(path.clone(), FsEventKind::Change));
        }
      }
    }
  };

  if !candidate_dirs.is_empty() {
    if aliased_parent
      && candidate_dirs.contains(norm)
      && let Some(event_source) = event_source
    {
      DirWatchHook::watch_dirs(event_source.as_ref(), std::slice::from_ref(norm));
    }
    let mut scanned = scan_directory_tree(manager, candidate_dirs, false, None).await;
    recover_replaced_files(&mut scanned, false);
    acc.record_reappeared_entries(manager, scanned);
  }
  if !nested_candidates.is_empty() {
    let watch_hook = event_source.map(|es| es.as_ref() as &dyn DirWatchHook);
    let mut scanned = scan_directory_tree(manager, nested_candidates, false, watch_hook).await;
    recover_replaced_files(&mut scanned, true);
    acc.record_scanned(manager, scanned);
  }
}
