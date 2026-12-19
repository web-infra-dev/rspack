use std::{sync::Arc, time::SystemTime};

use rspack_paths::InternedPath;
use rspack_util::time::current_time;

use super::{EventOrigin, EventTarget};
use crate::{
  directory_watcher::{DirectoryWatcher, RemovedSubdir},
  time::{ReportedBaseline, mtime_accuracy, mtime_to_millis},
  watcher_manager::WatcherManager,
};

pub(super) struct PresentEntry {
  pub(super) is_dir: bool,
  pub(super) is_symlink: bool,
  pub(super) effective_dir: bool,
  mtime: Option<SystemTime>,
  birthtime: SystemTime,
  pub(super) dir_link_real_path: Option<InternedPath>,
}

impl PresentEntry {
  pub(super) fn new(
    is_dir: bool,
    is_symlink: bool,
    effective_dir: bool,
    mtime: Option<SystemTime>,
    birthtime: SystemTime,
    dir_link_real_path: Option<InternedPath>,
  ) -> Self {
    Self {
      is_dir,
      is_symlink,
      effective_dir,
      mtime,
      birthtime,
      dir_link_real_path,
    }
  }
}

pub(super) enum PresentUpdate {
  Skip,
  Proceed {
    scan_new_subdir: Option<(InternedPath, bool)>,
  },
}

struct NonDirUpdate {
  proceed: bool,
  removed_subdir: RemovedSubdir,
}

pub(super) fn update_present_entry(
  manager: &Arc<WatcherManager>,
  target: &EventTarget<'_>,
  entry: &PresentEntry,
  origin: EventOrigin,
  appeared: bool,
) -> PresentUpdate {
  let Some(owner_dir) = target.owner.as_ref() else {
    if entry.is_dir
      && manager
        .directories
        .get(&target.norm)
        .is_some_and(|dw| dw.has_explicit_directory_sub())
      && let Some(current_mtime) = entry.mtime
    {
      mtime_accuracy(current_mtime);
    }
    return PresentUpdate::Proceed {
      scan_new_subdir: None,
    };
  };

  let already_explicit_dir = entry.is_dir
    && manager
      .directories
      .get(&target.norm)
      .is_some_and(|dw| dw.has_explicit_directory_sub());
  if already_explicit_dir && let Some(current_mtime) = entry.mtime {
    mtime_accuracy(current_mtime);
  }

  let mut removed_subdir = RemovedSubdir::None;
  let mut owner_scope = None;
  let mut need_record_new_dir = false;
  let mut owner_is_external = false;
  let mut followed_dir_target: Option<InternedPath> = None;
  let mut release_old_followed: Option<InternedPath> = None;
  let mut forget_waiting_symlink = false;
  let mut should_proceed = true;

  if let Some(mut dw) = manager.directories.get_mut(owner_dir) {
    if let EventOrigin::Linked(mtime) = origin {
      return if entry.is_symlink && dw.record_target_event(target.path, mtime) {
        PresentUpdate::Proceed {
          scan_new_subdir: None,
        }
      } else {
        PresentUpdate::Skip
      };
    }
    owner_scope = dw.scope();
    owner_is_external = dw.has_external_symlink_context();
    let is_watched_path = dw.entry_subscribers().has_file_or_missing(target.path);
    let is_nested = dw.nested_watching;
    if entry.is_dir
      && (is_watched_path || is_nested)
      && let Some(current_mtime) = entry.mtime
    {
      mtime_accuracy(current_mtime);
    }

    if is_watched_path && !matches!(origin, EventOrigin::Scan) {
      should_proceed = dedup_watched_entry(&mut dw, target, entry, appeared);
    }

    if should_proceed {
      if !entry.is_dir {
        if entry.is_symlink
          && manager.follow_symlinks
          && is_nested
          && let Some(real_path) = &entry.dir_link_real_path
        {
          if !dw.is_dir_symlink_entry(&target.norm) && dw.directories.contains(&target.norm) {
            removed_subdir = dw.remove_subdir_classified(&target.norm);
          }
          if !dw.directories.contains(&target.norm) {
            dw.set_directory(&target.norm, entry.birthtime, entry.mtime, false);
          }
          dw.record_dir_symlink_entry(target.norm.clone());
          dw.scan_mut().record_live_update(&target.norm);
          if let Some(old_real) = dw.followed_dir_symlink(&target.norm)
            && &old_real != real_path
          {
            dw.remove_followed_dir_symlink(&target.norm);
            release_old_followed = Some(old_real);
          }
          if !dw.has_followed_dir_symlink(&target.norm) {
            followed_dir_target = Some(real_path.clone());
          }
        } else {
          let non_dir = update_non_dir_entry(
            &mut dw,
            target,
            entry,
            manager.follow_symlinks,
            is_watched_path,
            origin,
          );
          should_proceed = non_dir.proceed;
          removed_subdir = non_dir.removed_subdir;
          if entry.is_symlink
            && manager.follow_symlinks
            && is_nested
            && !matches!(origin, EventOrigin::Scan | EventOrigin::Linked(_))
            && entry.dir_link_real_path.is_none()
            && dw.is_dir_symlink_entry(&target.norm)
          {
            if let Some(old_real) = dw.remove_followed_dir_symlink(&target.norm) {
              release_old_followed = Some(old_real);
            } else {
              forget_waiting_symlink = true;
            }
          }
        }
      } else {
        if dw.is_dir_symlink_entry(&target.norm) {
          removed_subdir = dw.remove_subdir_classified(&target.norm);
        }
        if !dw.directories.contains(&target.norm) && !already_explicit_dir {
          if is_nested {
            need_record_new_dir = true;
          } else {
            dw.set_directory(&target.norm, entry.birthtime, entry.mtime, false);
            dw.scan_mut().record_live_update(&target.norm);
          }
        }
      }
    }
  }

  if !should_proceed {
    return PresentUpdate::Skip;
  }

  if !matches!(removed_subdir, RemovedSubdir::None)
    || release_old_followed.is_some()
    || forget_waiting_symlink
    || followed_dir_target.is_some()
  {
    return finalize_present_symlink_changes(
      manager,
      owner_dir,
      &target.norm,
      owner_scope,
      entry,
      removed_subdir,
      release_old_followed,
      forget_waiting_symlink,
      followed_dir_target,
    );
  }

  if need_record_new_dir {
    let added =
      manager.record_discovered_directory(&target.norm, entry.birthtime, entry.mtime, false);
    return PresentUpdate::Proceed {
      scan_new_subdir: added.then(|| (target.norm.clone(), owner_is_external)),
    };
  }

  PresentUpdate::Proceed {
    scan_new_subdir: None,
  }
}

#[allow(clippy::too_many_arguments)]
#[inline(never)]
fn finalize_present_symlink_changes(
  manager: &WatcherManager,
  owner_dir: &InternedPath,
  target_norm: &InternedPath,
  owner_scope: Option<crate::symlink_scope::ScopeId>,
  entry: &PresentEntry,
  removed_subdir: RemovedSubdir,
  release_old_followed: Option<InternedPath>,
  forget_waiting_symlink: bool,
  followed_dir_target: Option<InternedPath>,
) -> PresentUpdate {
  let mut had_symlink_release = false;
  match removed_subdir {
    RemovedSubdir::None => {}
    RemovedSubdir::RealDir => manager.handle_directory_not_dir(target_norm),
    RemovedSubdir::FollowedSymlink(old_real) => {
      had_symlink_release = true;
      manager.release_followed_dir_symlink(owner_scope, owner_dir, target_norm, &old_real);
    }
    RemovedSubdir::WaitingSymlink => {
      manager.forget_waiting_entry(owner_scope, owner_dir, target_norm);
    }
  }
  if let Some(old_real) = release_old_followed {
    had_symlink_release = true;
    manager.release_followed_dir_symlink(owner_scope, owner_dir, target_norm, &old_real);
  }
  if forget_waiting_symlink {
    manager.forget_waiting_entry(owner_scope, owner_dir, target_norm);
  }
  if had_symlink_release {
    manager.run_cycle_gc_if_needed();
  }

  if let Some(real_path) = followed_dir_target {
    let scan_new_subdir = manager
      .attach_followed_dir_symlink(owner_dir, target_norm, &real_path, entry.mtime, None, None)
      .filter(|attach| attach.needs_scan)
      .map(|attach| (attach.target_dir, true));
    return PresentUpdate::Proceed { scan_new_subdir };
  }

  PresentUpdate::Proceed {
    scan_new_subdir: None,
  }
}

/// Watched file/missing deduplication and baseline advance.
/// Returns `false` when the event is an aged duplicate of the already-reported baseline.
fn dedup_watched_entry(
  dw: &mut DirectoryWatcher,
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
    && !(appeared && !dw.entry_subscribers().has_file(target.path))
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

fn update_non_dir_entry(
  dw: &mut DirectoryWatcher,
  target: &EventTarget<'_>,
  entry: &PresentEntry,
  follow_symlinks: bool,
  is_watched_path: bool,
  origin: EventOrigin,
) -> NonDirUpdate {
  let mut proceed = true;
  let followed_dir_symlink = entry.is_symlink
    && follow_symlinks
    && dw.directories.contains(&target.norm)
    && entry.effective_dir;
  let removed_subdir = if !followed_dir_symlink {
    dw.remove_subdir_classified(&target.norm)
  } else {
    RemovedSubdir::None
  };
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
    && dw.has_parent_watch_target(&target.norm)
    && let Some(current_mtime) = entry.mtime
  {
    dw.set_file_time(&target.norm, current_mtime, false, false);
  }
  NonDirUpdate {
    proceed,
    removed_subdir,
  }
}
