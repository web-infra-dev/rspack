use std::{
  sync::Arc,
  time::{SystemTime, UNIX_EPOCH},
};

use rspack_paths::InternedPath;
use rspack_util::time::current_time;

use super::{EventOrigin, EventTarget};
use crate::{
  FsEventKind, SymlinkWatchTarget,
  directory_watcher::DirectoryWatcher,
  scan::{ContextSymlinkTarget, resolve_context_symlink_in_dir},
  time::{ReportedBaseline, disk_mtime, metadata_mtime, mtime_accuracy, mtime_to_millis},
  watcher_manager::{WatcherManager, os_dir_path},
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
    scan_dirs: Vec<InternedPath>,
    attach_events: Vec<(InternedPath, FsEventKind)>,
    symlink_watch_targets: Vec<SymlinkWatchTarget>,
  },
}

struct NonDirUpdate {
  proceed: bool,
  was_dir_now_file: bool,
  clear_symlink: bool,
}

#[derive(Default)]
struct SymlinkSyncOutcome {
  scan_dirs: Vec<InternedPath>,
  attach_events: Vec<(InternedPath, FsEventKind)>,
  symlink_watch_targets: Vec<SymlinkWatchTarget>,
}

struct OwnerUpdateOutcome {
  should_proceed: bool,
  was_dir_now_file: bool,
  need_record_new_dir: bool,
  is_nested: bool,
  clear_symlink: bool,
}

impl Default for OwnerUpdateOutcome {
  fn default() -> Self {
    Self {
      should_proceed: true,
      was_dir_now_file: false,
      need_record_new_dir: false,
      is_nested: false,
      clear_symlink: false,
    }
  }
}

fn record_explicit_dir_accuracy(
  manager: &WatcherManager,
  target: &EventTarget<'_>,
  entry: &PresentEntry,
) -> bool {
  let already_explicit = entry.is_dir
    && manager
      .directories
      .get(&target.norm)
      .is_some_and(|dw| dw.has_explicit_directory_sub());
  if already_explicit && let Some(current_mtime) = entry.mtime {
    mtime_accuracy(current_mtime);
  }
  already_explicit
}

fn apply_owner_dir_update(
  manager: &WatcherManager,
  owner_dir: &InternedPath,
  target: &EventTarget<'_>,
  entry: &PresentEntry,
  origin: EventOrigin,
  appeared: bool,
  already_explicit_dir: bool,
) -> OwnerUpdateOutcome {
  let mut outcome = OwnerUpdateOutcome::default();
  let Some(mut dw) = manager.directories.get_mut(owner_dir) else {
    return outcome;
  };
  let is_watched_path = dw
    .routes()
    .entry_subscribers()
    .has_file_or_missing(target.path);
  outcome.is_nested = dw.nested_watching;
  if entry.is_dir
    && (is_watched_path || outcome.is_nested)
    && let Some(current_mtime) = entry.mtime
  {
    mtime_accuracy(current_mtime);
  }

  if is_watched_path && !matches!(origin, EventOrigin::Scan) {
    outcome.should_proceed =
      dedup_watched_entry(&mut dw, target, entry, manager.follow_symlinks, appeared);
  }

  if !outcome.should_proceed {
    return outcome;
  }

  if !entry.is_dir {
    let non_dir = update_non_dir_entry(&mut dw, target, entry, is_watched_path, origin);
    outcome.should_proceed = non_dir.proceed;
    outcome.was_dir_now_file = non_dir.was_dir_now_file;
    outcome.clear_symlink = non_dir.clear_symlink;
  } else {
    outcome.clear_symlink = dw.routes().has_outgoing_symlink(target.path);
    if !dw.has_subdir(&target.norm) && !already_explicit_dir {
      if outcome.is_nested {
        outcome.need_record_new_dir = true;
      } else {
        dw.set_directory(&target.norm, entry.birthtime, entry.mtime, false);
        dw.scan_mut().record_live_update(&target.norm);
      }
    }
  }
  outcome
}

pub(super) async fn update_present_entry(
  manager: &Arc<WatcherManager>,
  target: &EventTarget<'_>,
  entry: &PresentEntry,
  origin: EventOrigin,
  appeared: bool,
) -> PresentUpdate {
  let already_explicit_dir = record_explicit_dir_accuracy(manager, target, entry);
  let Some(owner_dir) = target.owner.as_ref() else {
    return PresentUpdate::Proceed {
      scan_dirs: Vec::new(),
      attach_events: Vec::new(),
      symlink_watch_targets: Vec::new(),
    };
  };

  let owner = apply_owner_dir_update(
    manager,
    owner_dir,
    target,
    entry,
    origin,
    appeared,
    already_explicit_dir,
  );
  if !owner.should_proceed {
    return PresentUpdate::Skip;
  }

  let mut symlink_watch_targets = Vec::new();
  if owner.clear_symlink {
    manager.detach_symlink_forward(owner_dir, target.path);
  }
  if owner.was_dir_now_file {
    symlink_watch_targets.extend(manager.handle_directory_not_dir(&target.norm));
  }
  if owner.need_record_new_dir {
    let added =
      manager.record_discovered_directory(&target.norm, entry.birthtime, entry.mtime, false);
    return PresentUpdate::Proceed {
      scan_dirs: added.then(|| target.norm.clone()).into_iter().collect(),
      attach_events: Vec::new(),
      symlink_watch_targets,
    };
  }

  if !matches!(origin, EventOrigin::Scan)
    && manager.follow_symlinks
    && owner.is_nested
    && entry.is_symlink
  {
    let sync = sync_context_symlink_entry(manager, owner_dir, target).await;
    symlink_watch_targets.extend(sync.symlink_watch_targets);
    return PresentUpdate::Proceed {
      scan_dirs: sync.scan_dirs,
      attach_events: sync.attach_events,
      symlink_watch_targets,
    };
  }

  PresentUpdate::Proceed {
    scan_dirs: Vec::new(),
    attach_events: Vec::new(),
    symlink_watch_targets,
  }
}

#[inline(never)]
async fn sync_context_symlink_entry(
  manager: &Arc<WatcherManager>,
  owner_dir: &InternedPath,
  target: &EventTarget<'_>,
) -> SymlinkSyncOutcome {
  let mut outcome = SymlinkSyncOutcome::default();
  match resolve_context_symlink_in_dir(owner_dir, target.path) {
    Some(ContextSymlinkTarget::Directory {
      target: target_dir,
      mtime,
    }) => {
      let min_dir_start_time = manager.min_ancestor_dir_start_time(owner_dir);
      if let Some((attach, watch_target)) = manager
        .attach_context_dir_symlink(
          owner_dir,
          target.path.clone(),
          &target_dir,
          mtime,
          min_dir_start_time,
        )
        .await
      {
        outcome.symlink_watch_targets.push(watch_target);
        if attach.was_initial || !attach.prev_exists || attach.rescan_self {
          outcome.scan_dirs.push(attach.target_norm.clone());
        }
        if !attach.was_initial && attach.prev_exists {
          outcome.attach_events.extend(attach.attach_events);
          if !attach.nested_subdirs.is_empty() {
            let (dirs_to_scan, sub_events) = manager.attach_existing_nested_subdirs(
              &attach.target_norm,
              attach.nested_subdirs,
              min_dir_start_time.unwrap_or(0),
            );
            outcome.scan_dirs.extend(dirs_to_scan);
            if min_dir_start_time.is_some() {
              outcome.attach_events.extend(sub_events);
            }
          }
        }
      }
    }
    Some(ContextSymlinkTarget::File {
      target: target_file,
      mtime: target_mtime,
    }) => {
      if let Some(watch_target) = manager
        .attach_context_file_symlink(owner_dir, target.path.clone(), target_file, target_mtime)
        .await
      {
        outcome.symlink_watch_targets.push(watch_target);
      }
    }
    Some(ContextSymlinkTarget::Dangling {
      target: target_path,
    }) => {
      if let Some(watch_target) = manager
        .attach_context_dangling_symlink(owner_dir, target.path.clone(), target_path)
        .await
      {
        outcome.symlink_watch_targets.push(watch_target);
      }
    }
    None => {
      manager.detach_symlink_forward(owner_dir, target.path);
    }
  }
  outcome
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
  let existing = dw.files.get(target.path);
  let existing_reported = existing.map_or(ReportedBaseline::Unknown, |rec| rec.reported);
  let scanned_file_baseline = !entry.is_dir
    && !(appeared && !dw.routes().entry_subscribers().has_file(target.path))
    && existing.is_some_and(|rec| rec.time.is_some_and(|t| t.mtime == current_mtime));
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
  is_watched_path: bool,
  origin: EventOrigin,
) -> NonDirUpdate {
  let mut proceed = true;
  let clear_symlink = !entry.is_symlink && dw.routes().has_outgoing_symlink(target.path);
  let was_dir_now_file = dw.remove_subdir(&target.norm);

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
    clear_symlink,
  }
}
