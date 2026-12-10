use std::{
  sync::Arc,
  time::{Duration, SystemTime},
};

use rspack_paths::{InternedPath, InternedPathSet, Utf8PathBuf as PathBuf};

use super::{
  ScannedEvent,
  fs::{
    DirPathsResult, EBUSY_MAX_RETRIES, ScannedEntry, ScannedEntryKind, is_retryable_ebusy,
    read_single_directory_paths, stat_accepted_entries,
  },
  task::{ScanControl, ScanRoundConfig, ScanTask},
};
use crate::{
  FsEventKind,
  directory_watcher::DirectoryWatcher,
  time::FileTime,
  watcher_manager::{WatcherManager, normalize_dir_path},
};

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
  discovered_child_dirs: Vec<(InternedPath, Option<SystemTime>)>,
  removed_subdirs: Vec<InternedPath>,
  replaced_subdirs: Vec<InternedPath>,
}

async fn read_dir_paths_with_retry(
  manager: &Arc<WatcherManager>,
  norm: &InternedPath,
  follow_symlinks: bool,
  read_dir_mtime: bool,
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
      read_single_directory_paths(&dir_arg, follow_symlinks, read_dir_mtime, &ancestry_arg)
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

fn handle_unreadable_directory(task: &ScanTask<'_>, initial: bool) -> DirectoryScanOutcome {
  let manager = task.manager();
  let dir = task.dir();
  let parent_missing_logicals = manager.parent_missing_logical_paths(dir);
  let Some((removed_subdirs, mut events)) = task.commit(|dw| {
    let removed_subdirs = dw.clear_for_unreadable_scan();
    if dw.has_explicit_directory_sub() {
      manager.absent_dws.insert(dir.clone());
    }
    let events = if initial {
      dw.collect_unreadable_initial_missing(&parent_missing_logicals)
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
  }) else {
    return DirectoryScanOutcome::Stop;
  };
  events
    .retain(|ev| ev.kind != FsEventKind::Remove || !manager.exists_in_input_fs(ev.path.as_ref()));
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
  initial: bool,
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
        if dw.is_live_updated_during_scan(&entry.path)
          || dw.is_live_updated_during_scan(&subdir_norm)
        {
          continue;
        }
        let (added, event) =
          dw.apply_scan_directory(&entry.path, birthtime, mtime, initial, min_dir_start_time);
        if let Some(kind) = event {
          events.push(ScannedEvent {
            path: entry.path,
            kind,
          });
        }
        if dw.nested_watching && (added || initial) {
          diff.discovered_child_dirs.push((subdir_norm, mtime));
        }
      }
      ScannedEntryKind::File { mtime } => {
        if dw.is_live_updated_during_scan(&entry.path) {
          continue;
        }
        let file_norm = normalize_dir_path(&entry.path);
        if dw.directories.remove(&file_norm) {
          dw.directory_safe_times.remove(&file_norm);
          diff.replaced_subdirs.push(file_norm);
        }
        if let Some(kind) = dw.apply_scan_file(&entry.path, mtime, initial, min_dir_start_time) {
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
      rec.time.is_some() && !seen_paths.contains(*path) && !dw.is_live_updated_during_scan(path)
    })
    .map(|(path, _)| path.clone())
    .collect();
  for stale in stale_files {
    let had_sub = dw.has_file_or_missing_sub(&stale);
    dw.set_missing(&stale, initial);
    if had_sub {
      events.push(ScannedEvent {
        path: stale,
        kind: FsEventKind::Remove,
      });
    } else if !initial && min_dir_start_time.is_some() {
      events.push(ScannedEvent {
        path: stale,
        kind: FsEventKind::Change,
      });
    }
  }

  let stale_dirs: Vec<_> = dw
    .directories
    .iter()
    .filter(|dir_path| !seen_paths.contains(*dir_path) && !dw.is_live_updated_during_scan(dir_path))
    .cloned()
    .collect();
  for stale_dir in stale_dirs {
    let had_sub = dw.has_file_or_missing_sub(&stale_dir);
    dw.set_missing(&stale_dir, initial);
    diff.removed_subdirs.push(stale_dir.clone());
    if had_sub {
      events.push(ScannedEvent {
        path: stale_dir,
        kind: FsEventKind::Remove,
      });
    } else if !initial && min_dir_start_time.is_some() {
      events.push(ScannedEvent {
        path: stale_dir,
        kind: FsEventKind::Change,
      });
    }
  }

  if initial && dw.initial_scan && !dw.has_initial_scan_again() {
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
  task: &ScanTask<'_>,
  child_dirs: Vec<(InternedPath, Option<SystemTime>)>,
  next_ancestry: &[PathBuf],
  min_dir_start_time: Option<u64>,
  events: &mut Vec<ScannedEvent>,
) -> (Vec<DiscoveredChild>, Vec<AlreadyScannedChild>) {
  let manager = task.manager();
  let dir = task.dir();
  let mut children_to_scan = Vec::new();
  let mut already_scanned = Vec::new();
  let start_time = min_dir_start_time.unwrap_or(0);

  for (child_dir, child_mtime) in child_dirs {
    if !task.is_child_active(&child_dir) {
      continue;
    }
    let (prev_exists, was_initial, rescan_self, attach_events, nested_subdirs) = {
      let mut child = manager.watcher_mut(&child_dir);
      let prev_exists = child.exists_on_disk;
      let was_initial = child.initial_scan;
      let turned_nested = child.set_nested_watching(true);
      child.parent_context = Some(dir.clone());
      child.exists_on_disk = true;
      if !was_initial && prev_exists {
        let attach_events = if let Some(min_st) = min_dir_start_time {
          child
            .collect_directory_attach_events(min_st, false, child_mtime)
            .into_iter()
            .map(|(path, kind)| ScannedEvent { path, kind })
            .collect()
        } else {
          Vec::new()
        };
        let (rescan_self, nested_subdirs) =
          child.nested_attach_plan(turned_nested, manager.follow_symlinks);
        (
          prev_exists,
          was_initial,
          rescan_self,
          attach_events,
          nested_subdirs,
        )
      } else {
        (prev_exists, was_initial, false, Vec::new(), Vec::new())
      }
    };
    if !task.is_child_active(&child_dir) {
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
      if rescan_self {
        events.extend(attach_events);
        children_to_scan.push(DiscoveredChild {
          dir: child_dir,
          ancestry: next_ancestry.to_vec(),
          initial: true,
        });
      } else {
        already_scanned.push(AlreadyScannedChild {
          dir: child_dir,
          attach_events,
          nested_subdirs,
          ancestry: next_ancestry.to_vec(),
          min_dir_start_time: start_time,
        });
      }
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
  task: &ScanTask<'_>,
  config: ScanRoundConfig,
  ancestry: &[PathBuf],
) -> DirectoryScanOutcome {
  let manager = task.manager();
  let dir = task.dir();
  let follow_symlinks = manager.follow_symlinks && config.nested_watching;
  let read_dir_mtime = config.initial && config.nested_watching;
  let Some(paths_result) =
    read_dir_paths_with_retry(manager, dir, follow_symlinks, read_dir_mtime, ancestry).await
  else {
    return DirectoryScanOutcome::Stop;
  };

  let (real_dir, dir_mtime, raw_paths) = match paths_result {
    DirPathsResult::Unreadable => return handle_unreadable_directory(task, config.initial),
    DirPathsResult::Paths {
      real_dir,
      dir_mtime,
      paths,
    } => (real_dir, dir_mtime, paths),
  };

  // Filter ignored entries without holding any DashMap lock before reading per-entry mtime.
  let accepted_paths = if manager.has_no_ignored() {
    raw_paths
  } else if manager.has_async_ignored() {
    let mut accepted = Vec::with_capacity(raw_paths.len());
    for path in raw_paths {
      if !config.watched_paths.contains(&path) {
        match task.control() {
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
      if !config.watched_paths.contains(&path) && manager.is_ignored_path(path.as_ref()).await {
        continue;
      }
      accepted.push(path);
    }
    accepted
  };

  match task.control() {
    ScanControl::Continue => {}
    ScanControl::Restart => return DirectoryScanOutcome::Restart,
    ScanControl::Stop => return DirectoryScanOutcome::Stop,
  }

  let accepted = if accepted_paths.is_empty() {
    Vec::new()
  } else {
    let real_dir_arg = real_dir.clone();
    let watched_paths = config.watched_paths;
    let follow_symlinks = manager.follow_symlinks;
    tokio::task::spawn_blocking(move || {
      stat_accepted_entries(
        real_dir_arg.as_ref(),
        accepted_paths,
        &watched_paths,
        follow_symlinks,
      )
    })
    .await
    .unwrap_or_default()
  };

  let mut next_ancestry = ancestry.to_vec();
  if let Some(real) = real_dir {
    next_ancestry.push(real);
  }

  let min_dir_start_time = manager.min_ancestor_dir_start_time(dir);
  let mut events = Vec::new();
  let Some(diff) = task.commit(|dw| {
    dw.exists_on_disk = true;
    manager.absent_dws.remove(dir);
    if config.initial
      && let Some(mtime) = dir_mtime
    {
      let dir_time = FileTime::initial(mtime);
      let effective_start = match (dw.min_directory_start_time(), min_dir_start_time) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
      };
      if effective_start.is_some_and(|st| st > 0 && dir_time.safe_time >= st) {
        dw.record_observed_dir_time(dir_time);
        events.push(ScannedEvent {
          path: dir.clone(),
          kind: FsEventKind::Change,
        });
      }
    }
    apply_scanned_entries(
      dw,
      accepted,
      config.initial,
      min_dir_start_time,
      &mut events,
    )
  }) else {
    return DirectoryScanOutcome::Stop;
  };

  for stale_dir in diff.removed_subdirs {
    manager.handle_directory_removed(&stale_dir);
  }
  for replaced_dir in diff.replaced_subdirs {
    manager.handle_directory_not_dir(&replaced_dir);
  }

  let (child_dirs, already_scanned_children) = attach_discovered_children(
    task,
    diff.discovered_child_dirs,
    &next_ancestry,
    min_dir_start_time,
    &mut events,
  );
  events
    .retain(|ev| ev.kind != FsEventKind::Remove || !manager.exists_in_input_fs(ev.path.as_ref()));

  DirectoryScanOutcome::Done {
    events,
    child_dirs,
    already_scanned_children,
    dir_read: true,
  }
}
