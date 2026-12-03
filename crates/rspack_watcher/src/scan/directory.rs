use std::{
  path::PathBuf,
  sync::Arc,
  time::{Duration, SystemTime},
};

use rspack_paths::{InternedPath, InternedPathSet};
use rspack_util::time::current_time;

use super::{
  ScanControl, ScannedEvent, check_scan_control,
  fs::{
    DirPathsResult, EBUSY_MAX_RETRIES, ScannedEntry, ScannedEntryKind, is_retryable_ebusy,
    read_single_directory_paths, stat_accepted_entries,
  },
};
use crate::{
  FsEventKind,
  directory_watcher::DirectoryWatcher,
  time::{mtime_accuracy, mtime_safe_time},
  watcher_manager::{WatcherManager, normalize_dir_path, os_dir_path},
};

pub(super) struct DirectoryScanRequest<'a> {
  pub(super) dir: &'a InternedPath,
  pub(super) norm: &'a InternedPath,
  pub(super) scan_id: u64,
  pub(super) initial: bool,
  pub(super) observed: bool,
  pub(super) changed_since: Option<u64>,
  pub(super) has_explicit_dir: bool,
  pub(super) watched_paths: InternedPathSet,
  pub(super) ancestry: &'a [PathBuf],
}

struct UnreadableDirOutcome {
  clear_parent_file: bool,
  exists_following_links: bool,
  target_mtime: Option<SystemTime>,
}

pub(super) enum DirectoryScanOutcome {
  Done {
    events: Vec<ScannedEvent>,
    child_dirs: Vec<(InternedPath, Vec<PathBuf>)>,
    dir_read: bool,
  },
  Restart,
  Stop,
}

#[derive(Default)]
struct ScanApplyDiff {
  new_child_dirs: Vec<InternedPath>,
  removed_subdirs: Vec<InternedPath>,
  replaced_subdirs: Vec<InternedPath>,
}

fn is_parent_child_active(
  manager: &WatcherManager,
  norm: &InternedPath,
  child_dir: &InternedPath,
  scan_id: u64,
) -> bool {
  !manager.is_closed()
    && manager.directories.get(norm).is_some_and(|dw| {
      dw.matches_scan_id(scan_id)
        && dw.nested_watching
        && dw.exists_on_disk
        && dw.directories.contains(child_dir)
    })
}

async fn read_dir_paths_with_retry(
  manager: &Arc<WatcherManager>,
  norm: &InternedPath,
  ancestry: &[PathBuf],
) -> Option<DirPathsResult> {
  let follow_symlinks = manager.follow_symlinks;
  let dir_clone = norm.clone();
  let ancestry_clone = ancestry.to_vec();
  let mut attempt = 0u32;

  loop {
    if manager.is_closed() {
      return None;
    }

    let dir_arg = dir_clone.clone();
    let ancestry_arg = ancestry_clone.clone();
    let blocking_res = tokio::task::spawn_blocking(move || {
      read_single_directory_paths(&dir_arg, follow_symlinks, &ancestry_arg)
    })
    .await;

    match blocking_res {
      Ok(Ok(result)) => return Some(result),
      Ok(Err(err)) if is_retryable_ebusy(&err) && attempt < EBUSY_MAX_RETRIES => {
        attempt += 1;
        tokio::time::sleep(Duration::from_millis(50 * u64::from(attempt))).await;
      }
      Ok(Err(_)) | Err(_) => return Some(DirPathsResult::Absent),
    }
  }
}

fn handle_unreadable_directory(
  manager: &WatcherManager,
  req: &DirectoryScanRequest<'_>,
  outcome: UnreadableDirOutcome,
) -> Vec<ScannedEvent> {
  let mut events = Vec::new();
  let still_valid = !manager.is_closed()
    && manager
      .directories
      .get(req.norm)
      .is_some_and(|dw| dw.matches_scan_id(req.scan_id) && dw.nested_watching);
  if !still_valid {
    return events;
  }

  if outcome.clear_parent_file {
    manager.handle_directory_removed(req.norm);
  } else {
    manager.handle_directory_not_dir(req.norm);
  }
  if let Some(mut dw) = manager.directories.get_mut(req.norm)
    && !dw.scanning
  {
    dw.initial_scan = false;
    dw.initial_scan_finished = current_time();
  }

  let is_also_missing = DirectoryWatcher::owner(req.norm)
    .and_then(|parent| manager.directories.get(&parent))
    .is_some_and(|parent_dw| {
      parent_dw.has_missing_sub(req.norm)
        || (req.dir != req.norm && parent_dw.has_missing_sub(req.dir))
    });
  if req.initial && req.has_explicit_dir && !is_also_missing {
    if !outcome.exists_following_links {
      events.push(ScannedEvent {
        path: req.norm.clone(),
        kind: FsEventKind::Remove,
      });
    } else if let Some(mtime) = outcome.target_mtime {
      mtime_accuracy(mtime);
      if req
        .changed_since
        .is_some_and(|since| mtime_safe_time(mtime) >= since)
      {
        events.push(ScannedEvent {
          path: req.norm.clone(),
          kind: FsEventKind::Change,
        });
      }
    }
  }
  events
}

fn apply_scanned_entries(
  dw: &mut DirectoryWatcher,
  accepted: Vec<ScannedEntry>,
  req: &DirectoryScanRequest<'_>,
  events: &mut Vec<ScannedEvent>,
) -> ScanApplyDiff {
  let mut diff = ScanApplyDiff::default();
  let mut seen_paths = InternedPathSet::default();

  for entry in accepted {
    seen_paths.insert(entry.path.clone());
    match entry.kind {
      ScannedEntryKind::Directory { birthtime, mtime } => {
        let subdir_norm = normalize_dir_path(&entry.path);
        if dw.live_updated_during_scan.contains(&entry.path)
          || dw.live_updated_during_scan.contains(&subdir_norm)
        {
          continue;
        }
        let (added, event) = dw.apply_scanned_directory(
          &entry.path,
          birthtime,
          mtime,
          req.initial,
          req.changed_since,
          true,
        );
        if let Some(kind) = event {
          events.push(ScannedEvent {
            path: entry.path,
            kind,
          });
        }
        if added || req.initial {
          diff.new_child_dirs.push(subdir_norm);
        }
      }
      ScannedEntryKind::File {
        mtime,
        target_mtime,
      } => {
        if dw.live_updated_during_scan.contains(&entry.path) {
          continue;
        }
        let file_norm = normalize_dir_path(&entry.path);
        if dw.directories.remove(&file_norm) {
          dw.directory_safe_times.remove(&file_norm);
          diff.replaced_subdirs.push(file_norm);
        }
        let effective_mtime = if dw.has_file_sub(&entry.path) {
          target_mtime.unwrap_or(mtime)
        } else {
          mtime
        };
        if let Some(kind) = dw.apply_scanned_file(
          &entry.path,
          effective_mtime,
          req.initial,
          req.observed,
          req.changed_since,
          true,
        ) {
          events.push(ScannedEvent {
            path: entry.path,
            kind,
          });
        }
      }
    }
  }

  let stale_files: Vec<_> = dw
    .context_files
    .iter()
    .filter(|path| !seen_paths.contains(*path) && !dw.live_updated_during_scan.contains(*path))
    .cloned()
    .collect();
  for stale in stale_files {
    dw.set_missing(&stale, req.initial);
  }

  let stale_dirs: Vec<_> = dw
    .directories
    .iter()
    .filter(|dir_path| {
      !seen_paths.contains(*dir_path) && !dw.live_updated_during_scan.contains(*dir_path)
    })
    .cloned()
    .collect();
  for stale_dir in stale_dirs {
    dw.set_missing(&stale_dir, req.initial);
    diff.removed_subdirs.push(stale_dir);
  }

  let missing_targets: Vec<InternedPath> = req
    .watched_paths
    .iter()
    .filter(|key| {
      dw.has_file_sub(key)
        && !dw.has_missing_sub(key)
        && !seen_paths.contains(*key)
        && !dw.live_updated_during_scan.contains(*key)
    })
    .cloned()
    .collect();
  for missing_target in missing_targets {
    if dw.mark_missing_file_target(&missing_target) {
      events.push(ScannedEvent {
        path: missing_target,
        kind: FsEventKind::Remove,
      });
    }
  }

  diff
}

fn attach_discovered_children(
  manager: &WatcherManager,
  req: &DirectoryScanRequest<'_>,
  child_dirs: Vec<InternedPath>,
  next_ancestry: &[PathBuf],
) -> Vec<(InternedPath, Vec<PathBuf>)> {
  let mut children_to_scan = Vec::with_capacity(child_dirs.len());
  for child_dir in child_dirs {
    if !is_parent_child_active(manager, req.norm, &child_dir, req.scan_id) {
      continue;
    }
    let prev_exists = {
      let mut child = manager.watcher_mut(&child_dir);
      let prev = child.exists_on_disk;
      child.parent_context = Some(req.norm.clone());
      child.exists_on_disk = true;
      child.set_nested_watching(true);
      prev
    };
    if !is_parent_child_active(manager, req.norm, &child_dir, req.scan_id) {
      let kept_explicit = {
        if let Some(mut child) = manager.directories.get_mut(&child_dir)
          && child.has_explicit_directory_sub()
        {
          child.parent_context = None;
          if !prev_exists && !os_dir_path(&child_dir).is_dir() {
            child.exists_on_disk = false;
            manager.absent_dws.insert(child_dir.clone());
          }
          true
        } else {
          false
        }
      };
      if !kept_explicit {
        manager.unsubscribe_parents(vec![child_dir]);
      }
      continue;
    }
    manager.absent_dws.remove(&child_dir);
    children_to_scan.push((child_dir, next_ancestry.to_vec()));
  }
  children_to_scan
}

#[inline(never)]
pub(super) async fn scan_watched_directory(
  manager: &Arc<WatcherManager>,
  req: DirectoryScanRequest<'_>,
) -> DirectoryScanOutcome {
  let Some(paths_result) = read_dir_paths_with_retry(manager, req.norm, req.ancestry).await else {
    return DirectoryScanOutcome::Stop;
  };

  let (real_dir, dir_mtime, raw_paths) = match paths_result {
    DirPathsResult::Absent => {
      let events = handle_unreadable_directory(
        manager,
        &req,
        UnreadableDirOutcome {
          clear_parent_file: true,
          exists_following_links: false,
          target_mtime: None,
        },
      );
      return DirectoryScanOutcome::Done {
        events,
        child_dirs: Vec::new(),
        dir_read: false,
      };
    }
    DirPathsResult::NotDirectory {
      target_mtime,
      exists_following_links,
    } => {
      let events = handle_unreadable_directory(
        manager,
        &req,
        UnreadableDirOutcome {
          clear_parent_file: false,
          exists_following_links,
          target_mtime,
        },
      );
      return DirectoryScanOutcome::Done {
        events,
        child_dirs: Vec::new(),
        dir_read: false,
      };
    }
    DirPathsResult::Paths {
      real_dir,
      dir_mtime,
      paths,
    } => (real_dir, dir_mtime, paths),
  };

  // Filter ignored entries WITHOUT holding any DashMap lock,
  // before reading per-entry mtime (#80).
  let accepted_paths = if manager.has_no_ignored() {
    raw_paths
  } else if manager.has_async_ignored() {
    let mut accepted = Vec::with_capacity(raw_paths.len());
    for path in raw_paths {
      if !req.watched_paths.contains(&path) {
        match check_scan_control(manager, req.norm, req.scan_id) {
          ScanControl::Continue => {}
          ScanControl::Restart => return DirectoryScanOutcome::Restart,
          ScanControl::Stop => return DirectoryScanOutcome::Stop,
        }
        if manager.is_ignored_path(path.as_ref()).await {
          continue;
        }
      }
      accepted.push(path);
    }
    accepted
  } else {
    let mut accepted = Vec::with_capacity(raw_paths.len());
    for path in raw_paths {
      if !req.watched_paths.contains(&path) && manager.is_ignored_path(path.as_ref()).await {
        continue;
      }
      accepted.push(path);
    }
    accepted
  };

  // Watchpack `doScan` L843: if another scan was requested before we start
  // stat'ing entries, abort this pass cleanly and restart from the top.
  match check_scan_control(manager, req.norm, req.scan_id) {
    ScanControl::Continue => {}
    ScanControl::Restart => return DirectoryScanOutcome::Restart,
    ScanControl::Stop => return DirectoryScanOutcome::Stop,
  }

  let accepted = if accepted_paths.is_empty() {
    Vec::new()
  } else {
    let real_dir_arg = real_dir.clone();
    let blocking_res = tokio::task::spawn_blocking(move || {
      stat_accepted_entries(real_dir_arg.as_ref(), accepted_paths)
    })
    .await;
    blocking_res.unwrap_or_default()
  };

  let mut events = Vec::new();
  if let Some(mtime) = dir_mtime {
    mtime_accuracy(mtime);
    if req.initial
      && req.has_explicit_dir
      && req
        .changed_since
        .is_some_and(|since| mtime_safe_time(mtime) >= since)
    {
      events.push(ScannedEvent {
        path: req.norm.clone(),
        kind: FsEventKind::Change,
      });
    }
  }

  let mut next_ancestry = req.ancestry.to_vec();
  if let Some(real) = real_dir {
    next_ancestry.push(real);
  }

  let diff = {
    if manager.is_closed() {
      return DirectoryScanOutcome::Stop;
    }
    let Some(mut dw) = manager.directories.get_mut(req.norm) else {
      return DirectoryScanOutcome::Stop;
    };
    if !dw.matches_scan_id(req.scan_id) || !dw.nested_watching {
      return DirectoryScanOutcome::Stop;
    }
    dw.exists_on_disk = true;
    manager.absent_dws.remove(req.norm);
    apply_scanned_entries(&mut dw, accepted, &req, &mut events)
  };

  for stale_dir in diff.removed_subdirs {
    manager.handle_directory_removed(&stale_dir);
  }
  for replaced_dir in diff.replaced_subdirs {
    manager.handle_directory_not_dir(&replaced_dir);
  }

  let child_dirs = attach_discovered_children(manager, &req, diff.new_child_dirs, &next_ancestry);

  DirectoryScanOutcome::Done {
    events,
    child_dirs,
    dir_read: true,
  }
}
