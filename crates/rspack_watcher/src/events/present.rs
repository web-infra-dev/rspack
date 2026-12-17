use std::{
  sync::Arc,
  time::{SystemTime, UNIX_EPOCH},
};

use rspack_paths::InternedPath;
use rspack_util::time::current_time;

use super::{EventOrigin, EventTarget};
use crate::{
  directory_watcher::DirectoryWatcher,
  time::{ReportedBaseline, disk_mtime, metadata_mtime, mtime_accuracy, mtime_to_millis},
  watcher_manager::{WatcherManager, os_dir_path},
};

pub(super) struct PresentEntry {
  pub(super) is_dir: bool,
  pub(super) is_symlink: bool,
  pub(super) effective_dir: bool,
  mtime: Option<SystemTime>,
  birthtime: SystemTime,
}

impl PresentEntry {
  pub(super) fn from_metadata(path: &InternedPath, meta: std::fs::Metadata) -> Self {
    let is_symlink = meta.file_type().is_symlink();
    let is_dir = meta.is_dir();
    let effective_dir = is_dir || (is_symlink && os_dir_path(path).is_dir());
    let mtime = metadata_mtime(&meta);
    let birthtime = if is_dir {
      meta
        .created()
        .or_else(|_| meta.modified())
        .unwrap_or(UNIX_EPOCH)
    } else {
      UNIX_EPOCH
    };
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
      scan_new_subdir: false,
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

  let mut was_dir_now_file = false;
  let mut need_record_new_dir = false;
  let mut should_proceed = true;

  let live_follow =
    manager.follow_symlinks && matches!(origin, EventOrigin::Disk { .. } | EventOrigin::Injected);
  let link_content = if live_follow
    && entry.is_symlink
    && manager
      .directories
      .get(owner_dir)
      .is_some_and(|dw| dw.entry_subscribers().contains(target.path))
  {
    std::fs::read_link(os_dir_path(target.path).as_ref()).ok()
  } else {
    None
  };

  if let Some(mut dw) = manager.directories.get_mut(owner_dir) {
    if let EventOrigin::Linked(mtime) = origin {
      return if entry.is_symlink && dw.record_target_event(target.path, mtime) {
        PresentUpdate::Proceed {
          scan_new_subdir: false,
        }
      } else {
        PresentUpdate::Skip
      };
    }
    let is_watched_path = dw.entry_subscribers().has_file_or_missing(target.path);
    let is_nested = dw.nested_watching;
    if entry.is_dir
      && (is_watched_path || is_nested)
      && let Some(current_mtime) = entry.mtime
    {
      mtime_accuracy(current_mtime);
    }

    if is_watched_path && !matches!(origin, EventOrigin::Scan) {
      let link_changed = live_follow
        && (entry.is_symlink && link_content.is_none()
          || dw.entry_subscribers_mut().update_link_content(
            target.path,
            link_content.as_ref().map(|path| path.as_os_str()),
          ));
      should_proceed = dedup_watched_entry(
        &mut dw,
        target,
        entry,
        manager.follow_symlinks,
        appeared,
        link_changed,
      );
    }

    if should_proceed {
      if !entry.is_dir {
        let non_dir = update_non_dir_entry(
          &mut dw,
          target,
          entry,
          manager.follow_symlinks,
          is_watched_path,
          origin,
        );
        should_proceed = non_dir.proceed;
        was_dir_now_file = non_dir.was_dir_now_file;
      } else if !dw.directories.contains(&target.norm) && !already_explicit_dir {
        if is_nested {
          need_record_new_dir = true;
        } else {
          dw.set_directory(&target.norm, entry.birthtime, entry.mtime, false);
          dw.scan_mut().record_live_update(&target.norm);
        }
      }
    }
  }

  if !should_proceed {
    return PresentUpdate::Skip;
  }

  if was_dir_now_file {
    manager.handle_directory_not_dir(&target.norm);
  }

  if need_record_new_dir {
    let added =
      manager.record_discovered_directory(&target.norm, entry.birthtime, entry.mtime, false);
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
  dw: &mut DirectoryWatcher,
  target: &EventTarget<'_>,
  entry: &PresentEntry,
  follow_symlinks: bool,
  appeared: bool,
  link_changed: bool,
) -> bool {
  let watched_mtime = if !follow_symlinks && !entry.is_dir && entry.is_symlink {
    disk_mtime(target.path).or(entry.mtime)
  } else {
    entry.mtime
  };
  let Some(current_mtime) = watched_mtime else {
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
  // Replacing a watched link can preserve its mtime while changing its destination.
  if aged && matches_baseline && !link_changed {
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
  let mut was_dir_now_file = false;
  let followed_dir_symlink = entry.is_symlink
    && follow_symlinks
    && dw.directories.contains(&target.norm)
    && os_dir_path(&target.norm).is_dir();
  if !followed_dir_symlink && dw.remove_subdir(&target.norm) {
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
    && dw.has_parent_watch_target(&target.norm)
    && let Some(current_mtime) = entry.mtime
  {
    dw.set_file_time(&target.norm, current_mtime, false, false);
  }
  NonDirUpdate {
    proceed,
    was_dir_now_file,
  }
}
