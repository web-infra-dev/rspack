use std::{
  sync::Arc,
  time::{SystemTime, UNIX_EPOCH},
};

use rspack_paths::InternedPath;
use rspack_util::time::current_time;

use super::{EventOrigin, EventTarget};
use crate::{
  WatchPattern,
  directory_watcher::DirectoryWatcher,
  scan::{ContextSymlinkTarget, resolve_context_symlink_in_dir},
  time::{ReportedBaseline, disk_mtime, metadata_mtime, mtime_accuracy, mtime_to_millis},
  watcher_manager::{WatcherManager, normalize_dir_path, os_dir_path},
};

pub(super) struct PresentEntry {
  pub(super) is_dir: bool,
  pub(super) is_symlink: bool,
  pub(super) effective_dir: bool,
  pub(super) mtime: Option<SystemTime>,
  pub(super) birthtime: SystemTime,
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
  Proceed {
    scan_new_subdir: bool,
    symlink_watch_patterns: Vec<WatchPattern>,
    rewatch_dir: Option<InternedPath>,
  },
}

struct NonDirUpdate {
  proceed: bool,
  was_dir_now_file: bool,
  followed_dir_symlink: bool,
  clear_file_symlink: bool,
}

#[derive(Default)]
struct SymlinkSyncOutcome {
  scan_new_subdir: bool,
  symlink_watch_patterns: Vec<WatchPattern>,
  rewatch_dir: Option<InternedPath>,
}

pub(super) async fn update_present_entry(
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
      symlink_watch_patterns: Vec::new(),
      rewatch_dir: None,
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
  let mut is_nested = false;
  let mut followed_dir_symlink = false;
  let mut clear_file_symlink = false;

  if let Some(mut dw) = manager.directories.get_mut(owner_dir) {
    let is_watched_path = dw
      .routes()
      .entry_subscribers()
      .has_file_or_missing(target.path);
    is_nested = dw.nested_watching;
    if entry.is_dir
      && (is_watched_path || is_nested)
      && let Some(current_mtime) = entry.mtime
    {
      mtime_accuracy(current_mtime);
    }

    if is_watched_path && !matches!(origin, EventOrigin::Scan) {
      should_proceed =
        dedup_watched_entry(&mut dw, target, entry, manager.follow_symlinks, appeared);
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
        followed_dir_symlink = non_dir.followed_dir_symlink;
        clear_file_symlink = non_dir.clear_file_symlink;
      } else {
        if dw.routes().has_outgoing_file_forward(target.path) {
          clear_file_symlink = true;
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

  if clear_file_symlink {
    manager.detach_file_symlink_forward(owner_dir, target.path);
  }

  if was_dir_now_file {
    manager.handle_directory_not_dir(&target.norm);
  }

  if need_record_new_dir {
    let added =
      manager.record_discovered_directory(&target.norm, entry.birthtime, entry.mtime, false);
    return PresentUpdate::Proceed {
      scan_new_subdir: added,
      symlink_watch_patterns: Vec::new(),
      rewatch_dir: None,
    };
  }

  if !matches!(origin, EventOrigin::Scan)
    && manager.follow_symlinks
    && is_nested
    && entry.is_symlink
  {
    let sync =
      sync_context_symlink_entry(manager, owner_dir, target, entry, followed_dir_symlink).await;
    return PresentUpdate::Proceed {
      scan_new_subdir: sync.scan_new_subdir,
      symlink_watch_patterns: sync.symlink_watch_patterns,
      rewatch_dir: sync.rewatch_dir,
    };
  }

  PresentUpdate::Proceed {
    scan_new_subdir: false,
    symlink_watch_patterns: Vec::new(),
    rewatch_dir: None,
  }
}

#[inline(never)]
async fn sync_context_symlink_entry(
  manager: &Arc<WatcherManager>,
  owner_dir: &InternedPath,
  target: &EventTarget<'_>,
  entry: &PresentEntry,
  followed_dir_symlink: bool,
) -> SymlinkSyncOutcome {
  let mut outcome = SymlinkSyncOutcome::default();
  match resolve_context_symlink_in_dir(owner_dir, target.path) {
    Some(ContextSymlinkTarget::Directory {
      target: target_dir,
      birthtime,
      mtime,
    }) => {
      manager.detach_file_symlink_forward(owner_dir, target.path);
      if super::symlink_sync::is_symlink_target_cycle(manager, owner_dir, &target_dir)
        || (!manager.has_no_ignored() && manager.is_ignored_path(target_dir.as_ref()).await)
      {
        if followed_dir_symlink {
          demote_followed_dir_symlink_to_file(manager, owner_dir, target, entry);
        }
        return outcome;
      }
      let target_norm = normalize_dir_path(&target_dir);
      if followed_dir_symlink {
        let existing = manager
          .directories
          .get(&target.norm)
          .and_then(|dw| dw.routes().canonical_alias().cloned());
        if existing.as_ref() != Some(&target_norm) {
          manager.reset_retargeted_symlink_dir(&target.norm);
          if let Some(armed) = manager.attach_symlink_dir_forward(&target.norm, &target_dir)
            && !crate::USE_DIRECTORY_WATCHES
          {
            outcome.symlink_watch_patterns.push(WatchPattern {
              path: armed,
              mode: notify::RecursiveMode::Recursive,
            });
          }
          outcome.scan_new_subdir = true;
          outcome.rewatch_dir = Some(target.norm.clone());
        }
      } else {
        let added = manager.record_discovered_directory(&target.norm, birthtime, mtime, false);
        if let Some(armed) = manager.attach_symlink_dir_forward(&target.norm, &target_dir)
          && !crate::USE_DIRECTORY_WATCHES
        {
          outcome.symlink_watch_patterns.push(WatchPattern {
            path: armed,
            mode: notify::RecursiveMode::Recursive,
          });
        }
        outcome.scan_new_subdir = added;
      }
    }
    Some(ContextSymlinkTarget::File {
      target: target_file,
      mtime: target_mtime,
    }) => {
      if followed_dir_symlink {
        demote_followed_dir_symlink_to_file(manager, owner_dir, target, entry);
      }
      if manager.has_no_ignored() || !manager.is_ignored_path(target_file.as_ref()).await {
        if let Some(target_owner) = manager.attach_file_symlink_forward(
          owner_dir,
          target.path.clone(),
          target_file,
          target_mtime,
        ) {
          outcome.symlink_watch_patterns.push(WatchPattern {
            path: target_owner,
            mode: notify::RecursiveMode::NonRecursive,
          });
        }
      } else {
        manager.detach_file_symlink_forward(owner_dir, target.path);
      }
    }
    None => {
      manager.detach_file_symlink_forward(owner_dir, target.path);
      if followed_dir_symlink {
        demote_followed_dir_symlink_to_file(manager, owner_dir, target, entry);
      }
    }
  }
  outcome
}

#[inline(never)]
fn demote_followed_dir_symlink_to_file(
  manager: &WatcherManager,
  owner_dir: &InternedPath,
  target: &EventTarget<'_>,
  entry: &PresentEntry,
) {
  if let Some(mut dw) = manager.directories.get_mut(owner_dir) {
    dw.remove_subdir(&target.norm);
    if let Some(current_mtime) = entry.mtime {
      dw.set_file_time(target.path, current_mtime, false, false);
    }
    dw.record_context_file_if_nested(target.path);
    dw.scan_mut().record_live_update(target.path);
  }
  manager.handle_directory_not_dir(&target.norm);
}

/// Watched file/missing deduplication and baseline advance.
/// Returns `false` when the event is an aged duplicate of the already-reported baseline.
fn dedup_watched_entry(
  dw: &mut DirectoryWatcher,
  target: &EventTarget<'_>,
  entry: &PresentEntry,
  follow_symlinks: bool,
  appeared: bool,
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
    && !(appeared && !dw.routes().entry_subscribers().has_file(target.path))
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
  let mut was_dir_now_file = false;
  let clear_file_symlink = !entry.is_symlink && dw.routes().has_outgoing_file_forward(target.path);
  let followed_dir_symlink = entry.is_symlink
    && follow_symlinks
    && dw.directories.contains(&target.norm)
    && os_dir_path(&target.norm).is_dir();
  if !followed_dir_symlink && dw.remove_subdir(&target.norm) {
    was_dir_now_file = true;
  }
  if !followed_dir_symlink {
    if !is_watched_path && !matches!(origin, EventOrigin::Scan) {
      let initial = dw.scan().is_initial()
        && !dw.has_forward_parents()
        && !dw.routes().has_entry_forward(target.path);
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
    followed_dir_symlink,
    clear_file_symlink,
  }
}
