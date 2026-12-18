use std::time::SystemTime;

use rspack_paths::{InternedPath, InternedPathSet};

use super::{
  DirWatchHook, ScanAncestry, ScanMode,
  fs::{ScannedEntry, ScannedEntryKind},
  on_scan_finished,
  pipeline::{ScanCompleted, ScanOutcome, ScanRequest},
};
use crate::{
  EventBatch, FsEvent, FsEventKind,
  graph::{DirGraph, DirId, NestedAttachPlan, SubId},
  paths::normalize_dir_path,
  time::FileTime,
  watcher_manager::WatcherManager,
};

pub(super) struct PendingScan {
  pub(super) dir: InternedPath,
  pub(super) ancestry: ScanAncestry,
  pub(super) initial: bool,
}

pub(super) struct AlreadyScannedChild {
  pub(super) dir: InternedPath,
  pub(super) attach_events: EventBatch,
  pub(super) nested_subdirs: Vec<InternedPath>,
  pub(super) ancestry: ScanAncestry,
  pub(super) min_dir_start_time: u64,
}

pub(super) struct AppliedScan {
  pub(super) events: EventBatch,
  pub(super) child_dirs: Vec<PendingScan>,
  pub(super) already_scanned_children: Vec<AlreadyScannedChild>,
  pub(super) unreadable_gone: bool,
  pub(super) restart: Option<ScanRequest>,
}

#[derive(Default)]
struct ScanApplyDiff {
  discovered_child_dirs: Vec<(InternedPath, Option<SystemTime>)>,
  removed_subdirs: Vec<InternedPath>,
  replaced_subdirs: Vec<InternedPath>,
  closed_subs: Vec<SubId>,
}

pub(super) fn try_begin_scan(
  manager: &WatcherManager,
  dir: InternedPath,
  mode: ScanMode,
  ancestry: ScanAncestry,
) -> Option<ScanRequest> {
  if manager.is_closed() {
    return None;
  }
  let mut graph = manager.lock_graph();
  let dir_id = graph.get_dir_id(&dir)?;
  let DirGraph { dirs, subs, .. } = &mut *graph;
  let dw = &mut dirs[dir_id];
  if dw.scan().is_scanning() {
    dw.scan_mut().request_again(mode);
    return None;
  }
  let scan_id = dw.scan_mut().begin();
  let nested_watching = dw.nested_watching;
  let watched_paths = dw.watched_target_paths(subs);
  Some(ScanRequest {
    dir,
    scan_id,
    mode,
    nested_watching,
    watched_paths,
    ancestry,
  })
}

fn finish_scan_round_locked(
  graph: &mut DirGraph,
  dir_id: DirId,
  dir: &InternedPath,
  scan_id: u64,
  ancestry: ScanAncestry,
  closed: bool,
) -> Option<ScanRequest> {
  let DirGraph { dirs, subs, .. } = graph;
  let dw = dirs.get_mut(dir_id)?;
  let restart = dw.scan_mut().finish(scan_id, !closed)?;
  let nested_watching = dw.nested_watching;
  let watched_paths = dw.watched_target_paths(subs);
  Some(ScanRequest {
    dir: dir.clone(),
    scan_id: restart.scan_id,
    mode: restart.mode,
    nested_watching,
    watched_paths,
    ancestry,
  })
}

fn is_child_active(
  graph: &DirGraph,
  parent_id: DirId,
  scan_id: u64,
  child_dir: &InternedPath,
) -> bool {
  graph.dirs.get(parent_id).is_some_and(|dw| {
    dw.scan().matches_id(scan_id)
      && dw.nested_watching
      && dw.exists_on_disk
      && dw.directories.contains_key(child_dir)
  })
}

fn handle_unreadable_directory(
  manager: &WatcherManager,
  dir: InternedPath,
  scan_id: u64,
  mode: ScanMode,
  ancestry: ScanAncestry,
  gone: bool,
) -> Option<AppliedScan> {
  let initial = mode.is_initial();
  let restart = {
    let mut graph = manager.lock_graph();
    let dir_id = graph.get_dir_id(&dir)?;
    if !graph.dirs[dir_id].scan().matches_id(scan_id) {
      return None;
    }
    let parent_missing_logicals = if initial {
      graph.parent_missing_logical_paths(&dir)
    } else {
      Default::default()
    };
    let mut closed_subs = Vec::new();
    let removed_subdirs = graph.dirs[dir_id].clear_for_unreadable_scan(&mut closed_subs);
    graph.close_subs(closed_subs);

    let events = if let Some(dw) = graph.dirs.get(dir_id) {
      let is_explicit = dw.has_explicit_directory_sub(&graph.subs);
      let evs = if initial {
        dw.collect_unreadable_initial_missing(&graph.subs, &parent_missing_logicals)
          .into_iter()
          .map(|path| FsEvent::new(path, FsEventKind::Remove))
          .collect()
      } else {
        Vec::new()
      };
      if gone && is_explicit {
        graph.absent_dirs.insert(dir_id);
        graph.attach_parent_guard(dir_id, true);
      } else if !gone {
        graph.absent_dirs.remove(&dir_id);
      }
      evs
    } else {
      Vec::new()
    };

    graph.clear_directory_subtree_stack(removed_subdirs);
    let restart = finish_scan_round_locked(
      &mut graph,
      dir_id,
      &dir,
      scan_id,
      ancestry,
      manager.is_closed(),
    );
    (events, restart)
  };

  if restart.1.is_none() {
    on_scan_finished(&dir);
  }

  Some(AppliedScan {
    events: restart.0,
    child_dirs: Vec::new(),
    already_scanned_children: Vec::new(),
    unreadable_gone: gone,
    restart: restart.1,
  })
}

fn apply_scanned_entries(
  graph: &mut DirGraph,
  dir_id: DirId,
  accepted: Vec<ScannedEntry>,
  initial: bool,
  min_dir_start_time: Option<u64>,
  events: &mut EventBatch,
) -> ScanApplyDiff {
  let mut diff = ScanApplyDiff::default();
  let mut seen_paths = InternedPathSet::default();

  for entry in accepted {
    seen_paths.insert(entry.path.clone());
    match entry.kind {
      ScannedEntryKind::Directory { birthtime, mtime } => {
        let subdir_norm = normalize_dir_path(&entry.path);
        seen_paths.insert(subdir_norm.clone());
        let skip = {
          let dw = &graph.dirs[dir_id];
          dw.scan().is_live_updated(&entry.path) || dw.scan().is_live_updated(&subdir_norm)
        };
        if skip {
          continue;
        }
        if graph.follow_symlinks {
          graph.update_symlink_file_target(
            dir_id,
            &entry.path,
            entry.is_symlink,
            entry.link_target,
          );
        }
        let DirGraph { dirs, subs, .. } = graph;
        let dw = &mut dirs[dir_id];
        let (added, event) = dw.apply_scan_directory(
          subs,
          &entry.path,
          birthtime,
          mtime,
          initial,
          min_dir_start_time,
        );
        if let Some(kind) = event {
          events.push(FsEvent::new(entry.path, kind));
        }
        if dw.nested_watching && (added || initial) {
          diff.discovered_child_dirs.push((subdir_norm, mtime));
        }
      }
      ScannedEntryKind::File { mtime } => {
        if graph.dirs[dir_id].scan().is_live_updated(&entry.path) {
          continue;
        }
        if graph.follow_symlinks {
          graph.update_symlink_file_target(
            dir_id,
            &entry.path,
            entry.is_symlink,
            entry.link_target,
          );
        }
        let file_norm = normalize_dir_path(&entry.path);
        let DirGraph { dirs, subs, .. } = graph;
        let dw = &mut dirs[dir_id];
        if dw.remove_subdir(&file_norm, &mut diff.closed_subs) {
          diff.replaced_subdirs.push(file_norm);
        }
        if let Some(kind) =
          dw.apply_scan_file(subs, &entry.path, mtime, initial, min_dir_start_time)
        {
          events.push(FsEvent::new(entry.path, kind));
        }
      }
    }
  }

  let DirGraph { dirs, subs, .. } = graph;
  let dw = &mut dirs[dir_id];

  let stale_files: Vec<_> = dw
    .files
    .iter()
    .filter(|(path, rec)| {
      rec.time.is_some() && !seen_paths.contains(*path) && !dw.scan().is_live_updated(path)
    })
    .map(|(path, _)| path.clone())
    .collect();
  for stale in stale_files {
    let had_sub = dw.has_entry_sub(subs, &stale);
    dw.set_missing(&stale, initial, &mut diff.closed_subs);
    if had_sub {
      events.push(FsEvent::new(stale, FsEventKind::Remove));
    } else if !initial && min_dir_start_time.is_some() {
      events.push(FsEvent::new(stale, FsEventKind::Change));
    }
  }

  let stale_dirs: Vec<_> = dw
    .directories
    .keys()
    .filter(|dir_path| !seen_paths.contains(*dir_path) && !dw.scan().is_live_updated(dir_path))
    .cloned()
    .collect();
  for stale_dir in stale_dirs {
    let had_sub = dw.has_entry_sub(subs, &stale_dir);
    dw.set_missing(&stale_dir, initial, &mut diff.closed_subs);
    diff.removed_subdirs.push(stale_dir.clone());
    if had_sub {
      events.push(FsEvent::new(stale_dir, FsEventKind::Remove));
    } else if !initial && min_dir_start_time.is_some() {
      events.push(FsEvent::new(stale_dir, FsEventKind::Change));
    }
  }

  if initial && dw.scan().is_initial() && !dw.scan().has_initial_scan_again() {
    for missing_path in dw.finish_initial_scan_and_collect_missing(subs, &seen_paths) {
      events.push(FsEvent::new(missing_path, FsEventKind::Remove));
    }
  }

  diff
}

fn attach_discovered_children(
  graph: &mut DirGraph,
  parent_id: DirId,
  scan_id: u64,
  child_dirs: Vec<(InternedPath, Option<SystemTime>)>,
  next_ancestry: &ScanAncestry,
  min_dir_start_time: Option<u64>,
  events: &mut EventBatch,
) -> (Vec<PendingScan>, Vec<AlreadyScannedChild>) {
  let mut children_to_scan = Vec::new();
  let mut already_scanned = Vec::new();
  let start_time = min_dir_start_time.unwrap_or(0);

  for (child_dir, child_mtime) in child_dirs {
    if !is_child_active(graph, parent_id, scan_id, &child_dir) {
      continue;
    }
    let Some((child_id, was_initial, prev_exists, turned_nested)) =
      graph.attach_nested_child(parent_id, &child_dir, 0)
    else {
      continue;
    };

    if !was_initial && prev_exists {
      let child = &mut graph.dirs[child_id];
      let attach_events = if let Some(min_st) = min_dir_start_time {
        child.collect_directory_attach_events(min_st, false, child_mtime)
      } else {
        Vec::new()
      };
      let (rescan_self, nested_subdirs) =
        match child.nested_attach_plan(turned_nested, graph.follow_symlinks) {
          NestedAttachPlan::None => (false, Vec::new()),
          NestedAttachPlan::RescanSelf => (true, Vec::new()),
          NestedAttachPlan::AttachSubdirs(subdirs) => (false, subdirs),
        };
      if rescan_self {
        events.extend(attach_events);
        children_to_scan.push(PendingScan {
          dir: child_dir,
          ancestry: next_ancestry.clone(),
          initial: true,
        });
      } else {
        already_scanned.push(AlreadyScannedChild {
          dir: child_dir,
          attach_events,
          nested_subdirs,
          ancestry: next_ancestry.clone(),
          min_dir_start_time: start_time,
        });
      }
    } else {
      children_to_scan.push(PendingScan {
        dir: child_dir,
        ancestry: next_ancestry.clone(),
        initial: was_initial,
      });
    }
  }

  (children_to_scan, already_scanned)
}

#[inline(never)]
pub(super) fn apply_scan_completed(
  manager: &WatcherManager,
  completed: ScanCompleted,
  watch_hook: Option<&dyn DirWatchHook>,
) -> Option<AppliedScan> {
  if manager.is_closed() {
    return None;
  }

  let ScanCompleted {
    dir,
    scan_id,
    mode,
    ancestry,
    outcome,
  } = completed;

  match outcome {
    ScanOutcome::Unreadable { gone } => {
      handle_unreadable_directory(manager, dir, scan_id, mode, ancestry, gone)
    }
    ScanOutcome::Entries {
      real_dir,
      dir_mtime,
      entries,
    } => {
      let initial = mode.is_initial();
      let (events, child_dirs, already_scanned_children, external_watch_dirs, restart) = {
        let mut graph = manager.lock_graph();
        let dir_id = graph.get_dir_id(&dir)?;
        if !graph.dirs[dir_id].scan().matches_id(scan_id) {
          return None;
        }
        let min_dir_start_time = graph.min_ancestor_dir_start_time(dir_id);
        let mut events = Vec::new();

        graph.absent_dirs.remove(&dir_id);
        graph.clear_swept_absent_ancestors(&dir);
        {
          let DirGraph { dirs, subs, .. } = &mut *graph;
          let dw = &mut dirs[dir_id];
          dw.mark_exists_on_disk(true);
          if initial && let Some(mtime) = dir_mtime {
            let dir_time = FileTime::initial(mtime);
            let effective_start = match (dw.min_directory_start_time(subs), min_dir_start_time) {
              (Some(a), Some(b)) => Some(a.min(b)),
              (a, b) => a.or(b),
            };
            if effective_start.is_some_and(|st| st > 0 && dir_time.safe_time >= st) {
              dw.record_observed_dir_time(dir_time);
              events.push(FsEvent::new(dir.clone(), FsEventKind::Change));
            }
          }
        }
        let mut guard_closed = Vec::new();
        graph.maybe_release_parent_guard(dir_id, &mut guard_closed);

        let diff = apply_scanned_entries(
          &mut graph,
          dir_id,
          entries,
          initial,
          min_dir_start_time,
          &mut events,
        );
        graph.close_subs(guard_closed);
        graph.close_subs(diff.closed_subs);

        for stale_dir in diff.removed_subdirs {
          graph.clear_directory_tree(&stale_dir, true);
        }
        for replaced_dir in diff.replaced_subdirs {
          graph.clear_directory_tree(&replaced_dir, false);
        }

        let external_watch_dirs = if manager.follow_symlinks && watch_hook.is_some() {
          graph.dir_symlink_file_watch_dirs(dir_id)
        } else {
          Vec::new()
        };

        let (child_dirs, already_scanned_children) = if diff.discovered_child_dirs.is_empty() {
          (Vec::new(), Vec::new())
        } else {
          let pushed;
          let next_ancestry = match real_dir {
            Some(real) => {
              pushed = ancestry.pushed(real);
              &pushed
            }
            None => &ancestry,
          };
          attach_discovered_children(
            &mut graph,
            dir_id,
            scan_id,
            diff.discovered_child_dirs,
            next_ancestry,
            min_dir_start_time,
            &mut events,
          )
        };

        let restart = finish_scan_round_locked(
          &mut graph,
          dir_id,
          &dir,
          scan_id,
          ancestry,
          manager.is_closed(),
        );
        (
          events,
          child_dirs,
          already_scanned_children,
          external_watch_dirs,
          restart,
        )
      };

      if let Some(hook) = watch_hook
        && !external_watch_dirs.is_empty()
      {
        hook.watch_external(&external_watch_dirs);
      }

      if restart.is_none() {
        on_scan_finished(&dir);
      }

      Some(AppliedScan {
        events,
        child_dirs,
        already_scanned_children,
        unreadable_gone: false,
        restart,
      })
    }
  }
}
