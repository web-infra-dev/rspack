use std::{path::PathBuf, sync::Arc, time::Duration};

use rspack_paths::{InternedPath, InternedPathSet};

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
  watcher_manager::{WatcherManager, normalize_dir_path},
};

pub(super) struct DirectoryScanRequest<'a> {
  pub(super) norm: &'a InternedPath,
  pub(super) scan_id: u64,
  pub(super) initial: bool,
  pub(super) nested_watching: bool,
  pub(super) watched_paths: InternedPathSet,
  pub(super) ancestry: &'a [PathBuf],
}

pub(crate) struct DiscoveredChild {
  pub(crate) dir: InternedPath,
  pub(super) ancestry: Vec<PathBuf>,
  pub(super) initial: bool,
}

pub(crate) struct AlreadyScannedChild {
  pub(super) dir: InternedPath,
  pub(super) attach_events: Vec<ScannedEvent>,
  pub(super) nested_subdirs: Vec<InternedPath>,
  pub(super) ancestry: Vec<PathBuf>,
  pub(super) min_dir_start_time: u64,
}

pub(super) enum DirectoryScanOutcome {
  Done {
    events: Vec<ScannedEvent>,
    child_dirs: Vec<DiscoveredChild>,
    already_scanned_children: Vec<AlreadyScannedChild>,
    dir_read: bool,
  },
  Restart,
  Stop,
}

#[derive(Default)]
struct ScanApplyDiff {
  discovered_child_dirs: Vec<InternedPath>,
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
  follow_symlinks: bool,
  ancestry: &[PathBuf],
) -> Option<DirPathsResult> {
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
      Ok(Err(_)) | Err(_) => return Some(DirPathsResult::Unreadable),
    }
  }
}

fn handle_unreadable_directory(
  manager: &WatcherManager,
  req: &DirectoryScanRequest<'_>,
) -> DirectoryScanOutcome {
  let parent_has_missing = manager.parent_has_missing_sub(req.norm);
  let (removed_subdirs, events) = {
    let Some(mut dw) = manager.directories.get_mut(req.norm) else {
      return DirectoryScanOutcome::Stop;
    };
    if manager.is_closed() || !dw.matches_scan_id(req.scan_id) {
      return DirectoryScanOutcome::Stop;
    }
    let removed_subdirs = dw.clear_for_unreadable_scan();
    if dw.has_explicit_directory_sub() {
      manager.absent_dws.insert(req.norm.clone());
    }
    let events = if req.initial {
      dw.collect_unreadable_initial_missing(parent_has_missing)
        .into_iter()
        .map(|path| ScannedEvent {
          path,
          kind: FsEventKind::Remove,
        })
        .collect()
    } else {
      Vec::new()
    };
    (removed_subdirs, events)
  };
  manager.clear_removed_subdirs(removed_subdirs);

  DirectoryScanOutcome::Done {
    events,
    child_dirs: Vec::new(),
    already_scanned_children: Vec::new(),
    dir_read: false,
  }
}

fn apply_scanned_entries(
  dw: &mut DirectoryWatcher,
  accepted: Vec<ScannedEntry>,
  req: &DirectoryScanRequest<'_>,
  min_dir_start_time: Option<u64>,
  events: &mut Vec<ScannedEvent>,
) -> ScanApplyDiff {
  let mut diff = ScanApplyDiff::default();
  let mut seen_paths = InternedPathSet::default();

  for entry in accepted {
    seen_paths.insert(entry.path.clone());
    match entry.kind {
      ScannedEntryKind::Directory { birthtime, mtime } => {
        let subdir_norm = normalize_dir_path(&entry.path);
        seen_paths.insert(subdir_norm.clone());
        if dw.live_updated_during_scan.contains(&entry.path)
          || dw.live_updated_during_scan.contains(&subdir_norm)
        {
          continue;
        }
        let (added, event) = dw.apply_scan_directory(
          &entry.path,
          birthtime,
          mtime,
          req.initial,
          min_dir_start_time,
        );
        if let Some(kind) = event {
          events.push(ScannedEvent {
            path: entry.path,
            kind,
          });
        }
        if dw.nested_watching && (added || req.initial) {
          diff.discovered_child_dirs.push(subdir_norm);
        }
      }
      ScannedEntryKind::File { mtime } => {
        if dw.live_updated_during_scan.contains(&entry.path) {
          continue;
        }
        let file_norm = normalize_dir_path(&entry.path);
        if dw.directories.remove(&file_norm) {
          dw.directory_safe_times.remove(&file_norm);
          diff.replaced_subdirs.push(file_norm);
        }
        if let Some(kind) = dw.apply_scan_file(&entry.path, mtime, req.initial, min_dir_start_time)
        {
          events.push(ScannedEvent {
            path: entry.path,
            kind,
          });
        }
      }
    }
  }

  let stale_files: Vec<_> = dw
    .files
    .iter()
    .filter(|(path, rec)| {
      rec.time.is_some()
        && !seen_paths.contains(*path)
        && !dw.live_updated_during_scan.contains(*path)
    })
    .map(|(path, _)| path.clone())
    .collect();
  for stale in stale_files {
    let had_sub = dw.has_file_or_missing_sub(&stale);
    dw.set_missing(&stale, req.initial);
    if had_sub {
      events.push(ScannedEvent {
        path: stale,
        kind: FsEventKind::Remove,
      });
    } else if !req.initial && min_dir_start_time.is_some() {
      events.push(ScannedEvent {
        path: stale,
        kind: FsEventKind::Change,
      });
    }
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
    let had_sub = dw.has_file_or_missing_sub(&stale_dir);
    dw.set_missing(&stale_dir, req.initial);
    diff.removed_subdirs.push(stale_dir.clone());
    if had_sub {
      events.push(ScannedEvent {
        path: stale_dir,
        kind: FsEventKind::Remove,
      });
    } else if !req.initial && min_dir_start_time.is_some() {
      events.push(ScannedEvent {
        path: stale_dir,
        kind: FsEventKind::Change,
      });
    }
  }

  if req.initial && !(dw.scan_again && dw.scan_again_initial) {
    for missing_path in dw.finish_initial_scan_and_collect_missing(&seen_paths) {
      events.push(ScannedEvent {
        path: missing_path,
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
  min_dir_start_time: Option<u64>,
) -> (Vec<DiscoveredChild>, Vec<AlreadyScannedChild>) {
  let mut children_to_scan = Vec::new();
  let mut already_scanned = Vec::new();
  let start_time = min_dir_start_time.unwrap_or(0);

  for child_dir in child_dirs {
    if !is_parent_child_active(manager, req.norm, &child_dir, req.scan_id) {
      continue;
    }
    let (prev_exists, was_initial, attach_events, nested_subdirs) = {
      let mut child = manager.watcher_mut(&child_dir);
      let prev_exists = child.exists_on_disk;
      let was_initial = child.initial_scan;
      let turned_nested = child.set_nested_watching(true);
      child.parent_context = Some(req.norm.clone());
      child.exists_on_disk = true;
      if !was_initial && prev_exists {
        let attach_events = if let Some(min_st) = min_dir_start_time {
          child
            .collect_directory_attach_events(min_st, false)
            .into_iter()
            .map(|(path, kind)| ScannedEvent { path, kind })
            .collect()
        } else {
          Vec::new()
        };
        let nested_subdirs = if turned_nested {
          child.nested_child_dirs()
        } else {
          Vec::new()
        };
        (prev_exists, was_initial, attach_events, nested_subdirs)
      } else {
        (prev_exists, was_initial, Vec::new(), Vec::new())
      }
    };
    if !is_parent_child_active(manager, req.norm, &child_dir, req.scan_id) {
      let kept_explicit = {
        if let Some(mut child) = manager.directories.get_mut(&child_dir)
          && child.has_explicit_directory_sub()
        {
          child.parent_context = None;
          if !prev_exists {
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
    if !was_initial && prev_exists {
      already_scanned.push(AlreadyScannedChild {
        dir: child_dir,
        attach_events,
        nested_subdirs,
        ancestry: next_ancestry.to_vec(),
        min_dir_start_time: start_time,
      });
    } else {
      children_to_scan.push(DiscoveredChild {
        dir: child_dir,
        ancestry: next_ancestry.to_vec(),
        initial: was_initial,
      });
    }
  }

  (children_to_scan, already_scanned)
}

#[inline(never)]
pub(super) async fn scan_watched_directory(
  manager: &Arc<WatcherManager>,
  req: DirectoryScanRequest<'_>,
) -> DirectoryScanOutcome {
  let follow_symlinks = manager.follow_symlinks && req.nested_watching;
  let Some(paths_result) =
    read_dir_paths_with_retry(manager, req.norm, follow_symlinks, req.ancestry).await
  else {
    return DirectoryScanOutcome::Stop;
  };

  let (real_dir, raw_paths) = match paths_result {
    DirPathsResult::Unreadable => return handle_unreadable_directory(manager, &req),
    DirPathsResult::Paths { real_dir, paths } => (real_dir, paths),
  };

  // Filter ignored entries without holding any DashMap lock before reading per-entry mtime.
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

  match check_scan_control(manager, req.norm, req.scan_id) {
    ScanControl::Continue => {}
    ScanControl::Restart => return DirectoryScanOutcome::Restart,
    ScanControl::Stop => return DirectoryScanOutcome::Stop,
  }

  let accepted = if accepted_paths.is_empty() {
    Vec::new()
  } else {
    let real_dir_arg = real_dir.clone();
    tokio::task::spawn_blocking(move || {
      stat_accepted_entries(real_dir_arg.as_ref(), accepted_paths)
    })
    .await
    .unwrap_or_default()
  };

  let mut next_ancestry = req.ancestry.to_vec();
  if let Some(real) = real_dir {
    next_ancestry.push(real);
  }

  let min_dir_start_time = manager.min_ancestor_dir_start_time(req.norm);
  let mut events = Vec::new();
  let diff = {
    if manager.is_closed() {
      return DirectoryScanOutcome::Stop;
    }
    let Some(mut dw) = manager.directories.get_mut(req.norm) else {
      return DirectoryScanOutcome::Stop;
    };
    if !dw.matches_scan_id(req.scan_id) {
      return DirectoryScanOutcome::Stop;
    }
    dw.exists_on_disk = true;
    manager.absent_dws.remove(req.norm);
    apply_scanned_entries(&mut dw, accepted, &req, min_dir_start_time, &mut events)
  };

  for stale_dir in diff.removed_subdirs {
    manager.handle_directory_removed(&stale_dir);
  }
  for replaced_dir in diff.replaced_subdirs {
    manager.handle_directory_not_dir(&replaced_dir);
  }

  let (child_dirs, already_scanned_children) = attach_discovered_children(
    manager,
    &req,
    diff.discovered_child_dirs,
    &next_ancestry,
    min_dir_start_time,
  );

  DirectoryScanOutcome::Done {
    events,
    child_dirs,
    already_scanned_children,
    dir_read: true,
  }
}
