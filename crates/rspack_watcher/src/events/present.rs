use std::{sync::Arc, time::SystemTime};

use rspack_util::time::current_time;
use slotmap::SlotMap;

use super::{EventOrigin, EventTarget};
use crate::{
  graph::{DirGraph, DirNode, SubId, Subscription},
  time::{ReportedBaseline, mtime_accuracy, mtime_to_millis},
  watcher_manager::WatcherManager,
};

pub(super) struct PresentEntry {
  pub(super) is_dir: bool,
  pub(super) is_symlink: bool,
  pub(super) effective_dir: bool,
  mtime: Option<SystemTime>,
  birthtime: SystemTime,
}

impl PresentEntry {
  pub(super) fn new(
    is_dir: bool,
    is_symlink: bool,
    effective_dir: bool,
    mtime: Option<SystemTime>,
    birthtime: SystemTime,
  ) -> Self {
    Self {
      is_dir,
      is_symlink,
      effective_dir,
      mtime,
      birthtime,
    }
  }
}

pub(super) enum PresentUpdate {
  Skip,
  Proceed { scan_new_subdir: bool },
}

struct NonDirUpdate {
  proceed: bool,
  was_dir_now_file: bool,
}

pub(super) fn update_present_entry(
  manager: &Arc<WatcherManager>,
  target: &EventTarget<'_>,
  entry: &PresentEntry,
  origin: EventOrigin,
  appeared: bool,
) -> PresentUpdate {
  let mut graph = manager.lock_graph();
  let Some(owner_dir) = target.owner.as_ref() else {
    if entry.is_dir
      && graph
        .get_dir(&target.norm)
        .is_some_and(|dw| dw.has_explicit_directory_sub(&graph.subs))
      && let Some(current_mtime) = entry.mtime
    {
      mtime_accuracy(current_mtime);
    }
    return PresentUpdate::Proceed {
      scan_new_subdir: false,
    };
  };

  let already_explicit_dir = entry.is_dir
    && graph
      .get_dir(&target.norm)
      .is_some_and(|dw| dw.has_explicit_directory_sub(&graph.subs));
  if already_explicit_dir && let Some(current_mtime) = entry.mtime {
    mtime_accuracy(current_mtime);
  }

  let mut was_dir_now_file = false;
  let mut need_record_new_dir = false;
  let mut should_proceed = true;
  let mut closed_subs = Vec::new();
  let follow_symlinks = graph.follow_symlinks;

  if let Some(owner_id) = graph.get_dir_id(owner_dir) {
    let DirGraph { dirs, subs, .. } = &mut *graph;
    let dw = &mut dirs[owner_id];
    if let EventOrigin::Linked(mtime) = origin {
      return if entry.is_symlink && dw.record_symlink_target_event(target.path, mtime) {
        PresentUpdate::Proceed {
          scan_new_subdir: false,
        }
      } else {
        PresentUpdate::Skip
      };
    }
    let is_watched_path = dw.has_entry_sub(subs, target.path);
    let is_nested = dw.nested_watching;
    if entry.is_dir
      && (is_watched_path || is_nested)
      && let Some(current_mtime) = entry.mtime
    {
      mtime_accuracy(current_mtime);
    }

    if is_watched_path && !matches!(origin, EventOrigin::Scan) {
      should_proceed = dedup_watched_entry(dw, subs, target, entry, appeared);
    }

    if should_proceed {
      if !entry.is_dir {
        let non_dir = update_non_dir_entry(
          dw,
          subs,
          target,
          entry,
          follow_symlinks,
          is_watched_path,
          origin,
          &mut closed_subs,
        );
        should_proceed = non_dir.proceed;
        was_dir_now_file = non_dir.was_dir_now_file;
      } else if !dw.directories.contains_key(&target.norm) && !already_explicit_dir {
        if is_nested {
          need_record_new_dir = true;
        } else {
          dw.set_directory(
            &target.norm,
            entry.birthtime,
            entry.mtime,
            false,
            is_watched_path,
          );
          dw.scan_mut().record_live_update(&target.norm);
        }
      }
    }
  }
  graph.close_subs(closed_subs);

  if !should_proceed {
    return PresentUpdate::Skip;
  }

  if was_dir_now_file {
    graph.clear_directory_tree(&target.norm, false);
  }

  if need_record_new_dir && let Some(owner_id) = graph.get_dir_id(owner_dir) {
    let has_entry_sub = {
      let DirGraph { dirs, subs, .. } = &*graph;
      dirs[owner_id].has_entry_sub(subs, &target.norm)
    };
    let added = graph.dirs[owner_id].set_directory(
      &target.norm,
      entry.birthtime,
      entry.mtime,
      false,
      has_entry_sub,
    );
    graph.dirs[owner_id]
      .scan_mut()
      .record_live_update(&target.norm);
    graph.attach_nested_child(owner_id, &target.norm, 0);
    return PresentUpdate::Proceed {
      scan_new_subdir: added,
    };
  }

  PresentUpdate::Proceed {
    scan_new_subdir: false,
  }
}

/// Watched file/missing deduplication and baseline advance.
/// Returns `false` when the event is an aged duplicate of the already-reported baseline.
fn dedup_watched_entry(
  dw: &mut DirNode,
  subs: &SlotMap<SubId, Subscription>,
  target: &EventTarget<'_>,
  entry: &PresentEntry,
  appeared: bool,
) -> bool {
  let Some(current_mtime) = entry.mtime else {
    return true;
  };
  let mtime_ms = mtime_to_millis(current_mtime);
  let present = if entry.is_dir {
    ReportedBaseline::Directory(Some(current_mtime))
  } else {
    ReportedBaseline::Present(current_mtime)
  };
  let aged = mtime_ms.saturating_add(mtime_accuracy(current_mtime)) < current_time();
  let existing_reported = dw
    .files
    .get(target.path)
    .map_or(ReportedBaseline::Unknown, |rec| rec.reported);
  let scanned_file_baseline = !entry.is_dir
    && !(appeared && !dw.has_file(subs, target.path))
    && dw
      .files
      .get(target.path)
      .is_some_and(|rec| rec.time.is_some_and(|t| t.mtime == current_mtime));
  let matches_baseline = existing_reported == present
    || (entry.is_dir && existing_reported == ReportedBaseline::Present(current_mtime))
    || scanned_file_baseline;
  if aged && matches_baseline {
    dw.scan_mut().record_live_update(target.path);
    return false;
  }
  dw.record_reported_present(target.path, current_mtime, entry.is_dir);
  dw.scan_mut().record_live_update(target.path);
  true
}

#[allow(clippy::too_many_arguments)]
fn update_non_dir_entry(
  dw: &mut DirNode,
  subs: &SlotMap<SubId, Subscription>,
  target: &EventTarget<'_>,
  entry: &PresentEntry,
  follow_symlinks: bool,
  is_watched_path: bool,
  origin: EventOrigin,
  closed_subs: &mut Vec<SubId>,
) -> NonDirUpdate {
  let mut proceed = true;
  let mut was_dir_now_file = false;
  let followed_dir_symlink = entry.is_symlink
    && follow_symlinks
    && dw.directories.contains_key(&target.norm)
    && entry.effective_dir;
  if !followed_dir_symlink && dw.remove_subdir(&target.norm, closed_subs) {
    was_dir_now_file = true;
  }
  if !followed_dir_symlink {
    if !is_watched_path && !matches!(origin, EventOrigin::Scan) {
      let initial = dw.scan().is_initial();
      if let Some(current_mtime) = entry.mtime
        && !dw.set_file_time(target.path, current_mtime, initial, false)
      {
        proceed = false;
      }
    } else if matches!(origin, EventOrigin::Scan)
      && let Some(current_mtime) = entry.mtime
    {
      dw.set_file_time(target.path, current_mtime, true, true);
    }
    if proceed {
      dw.record_context_file_if_nested(target.path);
      dw.scan_mut().record_live_update(target.path);
    }
  }
  // Keep symlink target mtime up to date if this is an explicit directory symlink.
  if proceed
    && !is_watched_path
    && dw.has_parent_guard_for(subs, &target.norm)
    && let Some(current_mtime) = entry.mtime
  {
    dw.set_file_time(&target.norm, current_mtime, false, false);
  }
  NonDirUpdate {
    proceed,
    was_dir_now_file,
  }
}
