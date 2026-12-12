use std::{
  sync::Arc,
  time::{Duration, SystemTime},
};

use rspack_paths::{InternedPath, InternedPathSet};

use super::{
  PendingScan, ScanAncestry, ScannedEvent,
  fs::{
    DirPathsResult, EBUSY_MAX_RETRIES, ScannedEntry, ScannedEntryKind, ScannedSymlinkTarget,
    is_retryable_ebusy, read_single_directory_paths, stat_accepted_entries,
  },
  task::{ScanControl, ScanRoundConfig, ScanTask},
};
use crate::{
  FsEventKind, WatchPattern,
  directory_watcher::{DirectoryWatcher, NestedAttachPlan},
  time::FileTime,
  watcher_manager::{WatcherManager, normalize_dir_path},
};

pub(crate) struct AlreadyScannedChild {
  pub(super) dir: InternedPath,
  pub(super) attach_events: Vec<ScannedEvent>,
  pub(super) nested_subdirs: Vec<InternedPath>,
  pub(super) ancestry: ScanAncestry,
  pub(super) min_dir_start_time: u64,
}

pub(super) enum DirectoryScanOutcome {
  Done {
    events: Vec<ScannedEvent>,
    child_dirs: Vec<PendingScan>,
    already_scanned_children: Vec<AlreadyScannedChild>,
    symlink_watch_patterns: Vec<WatchPattern>,
    dir_read: bool,
  },
  Restart,
  Stop,
}

struct DiscoveredChildDir {
  dir: InternedPath,
  mtime: Option<SystemTime>,
}

struct DiscoveredFileSymlink {
  link_path: InternedPath,
  target_file: InternedPath,
  target_mtime: Option<SystemTime>,
}

struct DiscoveredDirSymlink {
  link_path: InternedPath,
  target_dir: InternedPath,
  target_mtime: Option<SystemTime>,
}

#[derive(Default)]
struct ScanApplyDiff {
  discovered_child_dirs: Vec<DiscoveredChildDir>,
  discovered_file_symlinks: Vec<DiscoveredFileSymlink>,
  discovered_dir_symlinks: Vec<DiscoveredDirSymlink>,
  cleared_file_symlinks: Vec<InternedPath>,
  cleared_dir_symlinks: Vec<InternedPath>,
  removed_subdirs: Vec<InternedPath>,
  replaced_subdirs: Vec<InternedPath>,
}

async fn read_dir_paths_with_retry(
  manager: &Arc<WatcherManager>,
  norm: &InternedPath,
  follow_symlinks: bool,
  read_dir_mtime: bool,
  ancestry: &ScanAncestry,
) -> Option<DirPathsResult> {
  let dir_clone = norm.clone();
  let mut attempt = 0u32;

  loop {
    if manager.is_closed() {
      return None;
    }

    let dir_arg = dir_clone.clone();
    let ancestry_arg = ancestry.clone();
    let blocking_res = tokio::task::spawn_blocking(move || {
      read_single_directory_paths(
        &dir_arg,
        follow_symlinks,
        read_dir_mtime,
        ancestry_arg.as_slice(),
      )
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
  let Some((removed_subdirs, events)) = task.commit(|dw| {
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
  manager.clear_removed_subdirs(removed_subdirs);

  DirectoryScanOutcome::Done {
    events,
    child_dirs: Vec::new(),
    already_scanned_children: Vec::new(),
    symlink_watch_patterns: Vec::new(),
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
        if dw.scan().is_live_updated(&entry.path) || dw.scan().is_live_updated(&subdir_norm) {
          continue;
        }
        if dw.routes().has_outgoing_file_forward(&entry.path) {
          diff.cleared_file_symlinks.push(entry.path.clone());
        }
        if dw.routes().has_outgoing_dir_forward(&entry.path) {
          diff.cleared_dir_symlinks.push(entry.path.clone());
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
          diff.discovered_child_dirs.push(DiscoveredChildDir {
            dir: subdir_norm,
            mtime,
          });
        }
      }
      ScannedEntryKind::File {
        mtime,
        symlink_target,
      } => {
        if dw.scan().is_live_updated(&entry.path) {
          continue;
        }
        let file_norm = normalize_dir_path(&entry.path);
        if dw.remove_subdir(&file_norm) {
          diff.replaced_subdirs.push(file_norm);
        }
        match if dw.nested_watching {
          symlink_target
        } else {
          None
        } {
          Some(ScannedSymlinkTarget::File {
            target: target_file,
            mtime: target_mtime,
          }) => {
            if dw.routes().has_outgoing_dir_forward(&entry.path) {
              diff.cleared_dir_symlinks.push(entry.path.clone());
            }
            diff.discovered_file_symlinks.push(DiscoveredFileSymlink {
              link_path: entry.path.clone(),
              target_file,
              target_mtime,
            });
          }
          Some(ScannedSymlinkTarget::Directory {
            target: target_dir,
            mtime: target_mtime,
          }) => {
            if dw.routes().has_outgoing_file_forward(&entry.path) {
              diff.cleared_file_symlinks.push(entry.path.clone());
            }
            diff.discovered_dir_symlinks.push(DiscoveredDirSymlink {
              link_path: entry.path.clone(),
              target_dir,
              target_mtime,
            });
          }
          None => {
            if dw.routes().has_outgoing_file_forward(&entry.path) {
              diff.cleared_file_symlinks.push(entry.path.clone());
            }
            if dw.routes().has_outgoing_dir_forward(&entry.path) {
              diff.cleared_dir_symlinks.push(entry.path.clone());
            }
          }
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
      rec.time.is_some() && !seen_paths.contains(*path) && !dw.scan().is_live_updated(path)
    })
    .map(|(path, _)| path.clone())
    .collect();
  for stale in stale_files {
    let had_sub = dw.routes().entry_subscribers().has_file_or_missing(&stale);
    if dw.routes().has_outgoing_file_forward(&stale) {
      diff.cleared_file_symlinks.push(stale.clone());
    }
    if dw.routes().has_outgoing_dir_forward(&stale) {
      diff.cleared_dir_symlinks.push(stale.clone());
    }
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
    .filter(|dir_path| !seen_paths.contains(*dir_path) && !dw.scan().is_live_updated(dir_path))
    .cloned()
    .collect();
  for stale_dir in stale_dirs {
    let had_sub = dw
      .routes()
      .entry_subscribers()
      .has_file_or_missing(&stale_dir);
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

  if initial && dw.scan().is_initial() && !dw.scan().has_initial_scan_again() {
    for missing_path in dw.finish_initial_scan_and_collect_missing(&seen_paths) {
      events.push(ScannedEvent {
        path: missing_path,
        kind: FsEventKind::Remove,
      });
    }
  }

  diff
}

#[inline(never)]
fn attach_discovered_children(
  task: &ScanTask<'_>,
  child_dirs: Vec<DiscoveredChildDir>,
  next_ancestry: &ScanAncestry,
  min_dir_start_time: Option<u64>,
  events: &mut Vec<ScannedEvent>,
  children_to_scan: &mut Vec<PendingScan>,
  already_scanned: &mut Vec<AlreadyScannedChild>,
) {
  let manager = task.manager();
  let dir = task.dir();
  let start_time = min_dir_start_time.unwrap_or(0);

  for DiscoveredChildDir {
    dir: child_dir,
    mtime: child_mtime,
  } in child_dirs
  {
    if !task.is_child_active(&child_dir) {
      continue;
    }
    let (prev_exists, was_initial, rescan_self, attach_events, nested_subdirs) = {
      let mut child = manager.watcher_mut(&child_dir);
      let prev_exists = child.exists_on_disk;
      let was_initial = child.scan().is_initial();
      let turned_nested = child.attach_parent_context(dir.clone());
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
          match child.nested_attach_plan(turned_nested, manager.follow_symlinks) {
            NestedAttachPlan::None => (false, Vec::new()),
            NestedAttachPlan::RescanSelf => (true, Vec::new()),
            NestedAttachPlan::AttachSubdirs(subdirs) => (false, subdirs),
          };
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
          child.detach_parent_context(dir);
          if !prev_exists {
            child.mark_exists_on_disk(false);
            manager.absent_dws.insert(child_dir.clone());
          }
          true
        } else {
          false
        }
      };
      if !kept_explicit {
        manager.unsubscribe_parents(vec![(dir.clone(), child_dir)]);
      }
      continue;
    }
    manager.absent_dws.remove(&child_dir);
    queue_attached_child(
      child_dir,
      prev_exists,
      was_initial,
      rescan_self,
      attach_events,
      nested_subdirs,
      next_ancestry,
      start_time,
      events,
      children_to_scan,
      already_scanned,
    );
  }
}

#[allow(clippy::too_many_arguments)]
fn queue_attached_child(
  child_dir: InternedPath,
  prev_exists: bool,
  was_initial: bool,
  rescan_self: bool,
  attach_events: Vec<ScannedEvent>,
  nested_subdirs: Vec<InternedPath>,
  next_ancestry: &ScanAncestry,
  start_time: u64,
  events: &mut Vec<ScannedEvent>,
  children_to_scan: &mut Vec<PendingScan>,
  already_scanned: &mut Vec<AlreadyScannedChild>,
) {
  if !was_initial && prev_exists {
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

#[allow(clippy::too_many_arguments)]
#[inline(never)]
async fn attach_discovered_dir_symlinks(
  task: &ScanTask<'_>,
  dir_symlinks: Vec<DiscoveredDirSymlink>,
  next_ancestry: &ScanAncestry,
  min_dir_start_time: Option<u64>,
  events: &mut Vec<ScannedEvent>,
  children_to_scan: &mut Vec<PendingScan>,
  already_scanned: &mut Vec<AlreadyScannedChild>,
  symlink_watch_patterns: &mut Vec<WatchPattern>,
) {
  let manager = task.manager();
  let dir = task.dir();
  let start_time = min_dir_start_time.unwrap_or(0);

  for DiscoveredDirSymlink {
    link_path,
    target_dir,
    target_mtime,
  } in dir_symlinks
  {
    if !task.is_active() {
      break;
    }
    if !manager.has_no_ignored() && manager.is_ignored_path(target_dir.as_ref()).await {
      manager.detach_dir_symlink_forward(dir, &link_path);
      continue;
    }
    let target_norm = normalize_dir_path(&target_dir);
    if next_ancestry
      .as_slice()
      .iter()
      .any(|ancestor| ancestor.as_path().starts_with(target_norm.as_path()))
    {
      manager.detach_dir_symlink_forward(dir, &link_path);
      continue;
    }
    let Some(attach) = manager.attach_dir_symlink_forward(
      dir,
      link_path.clone(),
      &target_norm,
      target_mtime,
      min_dir_start_time,
    ) else {
      continue;
    };
    if !task.is_active() {
      manager.detach_dir_symlink_forward(dir, &link_path);
      break;
    }
    if !crate::USE_DIRECTORY_WATCHES {
      symlink_watch_patterns.push(WatchPattern {
        path: attach.target_norm.clone(),
        mode: notify::RecursiveMode::Recursive,
      });
    }
    let attach_events = attach
      .attach_events
      .into_iter()
      .map(|(path, kind)| ScannedEvent { path, kind })
      .collect();
    queue_attached_child(
      attach.target_norm,
      attach.prev_exists,
      attach.was_initial,
      attach.rescan_self,
      attach_events,
      attach.nested_subdirs,
      next_ancestry,
      start_time,
      events,
      children_to_scan,
      already_scanned,
    );
  }
}

#[inline(never)]
pub(super) async fn scan_watched_directory(
  task: &ScanTask<'_>,
  config: ScanRoundConfig,
  ancestry: &ScanAncestry,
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

  let min_dir_start_time = manager.min_ancestor_dir_start_time(dir);
  let mut events = Vec::new();
  let Some(diff) = task.commit(|dw| {
    dw.mark_exists_on_disk(true);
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
  for stale_link in diff.cleared_file_symlinks {
    manager.detach_file_symlink_forward(dir, &stale_link);
  }
  for stale_dir_link in diff.cleared_dir_symlinks {
    manager.detach_dir_symlink_forward(dir, &stale_dir_link);
  }

  let mut symlink_watch_patterns = Vec::new();
  for DiscoveredFileSymlink {
    link_path,
    target_file,
    target_mtime,
  } in diff.discovered_file_symlinks
  {
    if manager.has_no_ignored() || !manager.is_ignored_path(target_file.as_ref()).await {
      if let Some(target_owner) =
        manager.attach_file_symlink_forward(dir, link_path, target_file, target_mtime)
      {
        symlink_watch_patterns.push(WatchPattern {
          path: target_owner,
          mode: notify::RecursiveMode::NonRecursive,
        });
      }
    } else {
      manager.detach_file_symlink_forward(dir, &link_path);
    }
  }

  let mut child_dirs = Vec::new();
  let mut already_scanned_children = Vec::new();
  if !diff.discovered_child_dirs.is_empty() || !diff.discovered_dir_symlinks.is_empty() {
    let next_ancestry = match real_dir {
      Some(real) => ancestry.pushed(real),
      None => ancestry.clone(),
    };
    if !diff.discovered_child_dirs.is_empty() {
      attach_discovered_children(
        task,
        diff.discovered_child_dirs,
        &next_ancestry,
        min_dir_start_time,
        &mut events,
        &mut child_dirs,
        &mut already_scanned_children,
      );
    }
    if !diff.discovered_dir_symlinks.is_empty() {
      attach_discovered_dir_symlinks(
        task,
        diff.discovered_dir_symlinks,
        &next_ancestry,
        min_dir_start_time,
        &mut events,
        &mut child_dirs,
        &mut already_scanned_children,
        &mut symlink_watch_patterns,
      )
      .await;
    }
  }

  DirectoryScanOutcome::Done {
    events,
    child_dirs,
    already_scanned_children,
    symlink_watch_patterns,
    dir_read: true,
  }
}
