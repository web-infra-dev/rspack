use std::{
  path::PathBuf,
  sync::{Arc, atomic::AtomicBool},
  time::{Duration, SystemTime},
};

use rspack_paths::{InternedPath, InternedPathSet};

use super::{
  ScannedEvent,
  fs::{
    DirPathsResult, EBUSY_MAX_RETRIES, ScannedEntry, ScannedEntryKind, is_retryable_ebusy,
    read_single_directory_paths, stat_accepted_entries,
  },
  is_cancelled, mark_missing_file_target,
  targets::WatchedTarget,
};
use crate::{
  FsEventKind,
  directory_watcher::DirectoryWatcher,
  time::{ReportedBaseline, mtime_accuracy, mtime_safe_time},
  watcher_manager::{WatcherManager, normalize_dir_path, os_dir_path},
};

pub(super) struct NestedScanRequest<'a> {
  pub(super) dir: &'a InternedPath,
  pub(super) norm: &'a InternedPath,
  pub(super) generation: u64,
  pub(super) cancel: &'a Arc<AtomicBool>,
  pub(super) initial: bool,
  pub(super) observed: bool,
  pub(super) changed_since: Option<u64>,
  pub(super) has_explicit_dir: bool,
  pub(super) targets: &'a [WatchedTarget],
  pub(super) ancestry: &'a [PathBuf],
}

struct UnreadableDirOutcome {
  clear_parent_file: bool,
  exists_following_links: bool,
  target_mtime: Option<SystemTime>,
}

#[derive(Default)]
pub(super) struct NestedScanOutput {
  pub(super) events: Vec<ScannedEvent>,
  pub(super) child_dirs: Vec<(InternedPath, Vec<PathBuf>)>,
  pub(super) dir_read: bool,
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
  generation: u64,
  cancel: &AtomicBool,
) -> bool {
  !is_cancelled(manager, cancel)
    && manager.directories.get(norm).is_some_and(|dw| {
      dw.scan_generation == generation
        && dw.nested_watching
        && dw.exists_on_disk
        && dw.directories.contains(child_dir)
    })
}

async fn read_dir_paths_with_retry(
  manager: &Arc<WatcherManager>,
  norm: &InternedPath,
  cancel: &Arc<AtomicBool>,
  ancestry: &[PathBuf],
) -> Option<DirPathsResult> {
  let follow_symlinks = manager.follow_symlinks;
  let dir_clone = norm.clone();
  let ancestry_clone = ancestry.to_vec();
  let mut attempt = 0u32;

  loop {
    if is_cancelled(manager, cancel) {
      return None;
    }
    let Ok(_permit) = manager.scan_semaphore.acquire().await else {
      return None;
    };
    if is_cancelled(manager, cancel) {
      return None;
    }

    let dir_arg = dir_clone.clone();
    let ancestry_arg = ancestry_clone.clone();
    let blocking_res = tokio::task::spawn_blocking(move || {
      read_single_directory_paths(&dir_arg, follow_symlinks, &ancestry_arg)
    })
    .await;
    drop(_permit);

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
  req: &NestedScanRequest<'_>,
  outcome: UnreadableDirOutcome,
) -> Vec<ScannedEvent> {
  let mut events = Vec::new();
  let still_valid = !is_cancelled(manager, req.cancel)
    && manager
      .directories
      .get(req.norm)
      .is_some_and(|dw| dw.scan_generation == req.generation && dw.nested_watching);
  if !still_valid {
    return events;
  }

  if outcome.clear_parent_file {
    manager.handle_directory_removed(req.norm);
  } else {
    manager.handle_directory_not_dir(req.norm);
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
  req: &NestedScanRequest<'_>,
  events: &mut Vec<ScannedEvent>,
) -> ScanApplyDiff {
  let mut diff = ScanApplyDiff::default();
  let mut seen_paths = InternedPathSet::default();

  for entry in accepted {
    seen_paths.insert(entry.path.clone());
    let is_file_sub = dw.has_file_sub(&entry.path);
    let is_missing_sub = dw.has_missing_sub(&entry.path);
    let target_since = if is_file_sub || is_missing_sub {
      let sub_start = dw
        .watchers
        .get(&entry.path)
        .and_then(|subs| subs.iter().map(|s| s.start_time).min());
      match (sub_start, req.changed_since) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
      }
    } else {
      req.changed_since
    };

    match entry.kind {
      ScannedEntryKind::Directory { birthtime, mtime } => {
        let subdir_norm = normalize_dir_path(&entry.path);
        if dw.live_updated_during_scan.contains(&entry.path)
          || dw.live_updated_during_scan.contains(&subdir_norm)
        {
          continue;
        }
        if let Some(m) = mtime {
          mtime_accuracy(m);
        }
        let change_time = if is_missing_sub || is_file_sub {
          mtime.unwrap_or(birthtime)
        } else {
          birthtime
        };
        let dir_changed = (!req.initial && is_missing_sub)
          || target_since.is_some_and(|since| mtime_safe_time(change_time) >= since);
        let baseline_mtime = if dir_changed { mtime } else { None };
        let added = dw.set_directory(&subdir_norm, birthtime, baseline_mtime, req.initial);
        if added || req.initial {
          diff.new_child_dirs.push(subdir_norm);
        }
        if dir_changed {
          let kind = if is_missing_sub && !is_file_sub {
            FsEventKind::Create
          } else {
            FsEventKind::Change
          };
          events.push(ScannedEvent {
            path: entry.path,
            kind,
          });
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
        let effective_mtime = if is_file_sub {
          target_mtime.unwrap_or(mtime)
        } else {
          mtime
        };
        dw.set_file_time(&entry.path, effective_mtime, !req.observed, true);
        dw.context_files.insert(entry.path.clone());

        let file_changed =
          target_since.is_some_and(|since| mtime_safe_time(effective_mtime) >= since);
        if is_file_sub {
          let record = dw.files.entry(entry.path.clone()).or_default();
          let live_appeared =
            !req.initial && record.reported != ReportedBaseline::Present(effective_mtime);
          if file_changed || live_appeared {
            record.reported = ReportedBaseline::Present(effective_mtime);
            events.push(ScannedEvent {
              path: entry.path,
              kind: if live_appeared {
                FsEventKind::Create
              } else {
                FsEventKind::Change
              },
            });
          } else if !matches!(record.reported, ReportedBaseline::Present(_)) {
            record.reported = ReportedBaseline::Present(effective_mtime);
          }
        } else if is_missing_sub {
          if file_changed || !req.initial {
            let record = dw.files.entry(entry.path.clone()).or_default();
            record.reported = ReportedBaseline::Present(effective_mtime);
            events.push(ScannedEvent {
              path: entry.path,
              kind: FsEventKind::Create,
            });
          }
        } else if file_changed {
          events.push(ScannedEvent {
            path: entry.path,
            kind: FsEventKind::Change,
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

  for target in req.targets {
    if dw.has_file_sub(&target.path)
      && !dw.has_missing_sub(&target.path)
      && !seen_paths.contains(&target.path)
      && !dw.live_updated_during_scan.contains(&target.path)
    {
      mark_missing_file_target(dw, target.path.clone(), events);
    }
  }

  diff
}

#[inline(never)]
pub(super) async fn scan_nested_directory(
  manager: &Arc<WatcherManager>,
  req: NestedScanRequest<'_>,
) -> NestedScanOutput {
  let Some(paths_result) =
    read_dir_paths_with_retry(manager, req.norm, req.cancel, req.ancestry).await
  else {
    return NestedScanOutput::default();
  };

  if is_cancelled(manager, req.cancel) {
    return NestedScanOutput::default();
  }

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
      return NestedScanOutput {
        events,
        ..Default::default()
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
      return NestedScanOutput {
        events,
        ..Default::default()
      };
    }
    DirPathsResult::Paths {
      real_dir,
      dir_mtime,
      paths,
    } => (real_dir, dir_mtime, paths),
  };

  let watched_set: InternedPathSet = req.targets.iter().map(|t| t.path.clone()).collect();

  // Filter ignored entries WITHOUT holding any DashMap lock or semaphore permit,
  // before reading per-entry mtime (#80).
  let mut accepted_paths = Vec::with_capacity(raw_paths.len());
  for path in raw_paths {
    if is_cancelled(manager, req.cancel) {
      return NestedScanOutput::default();
    }
    if !watched_set.contains(&path) && manager.is_ignored_path(path.as_ref()).await {
      continue;
    }
    accepted_paths.push(path);
  }

  if is_cancelled(manager, req.cancel) {
    return NestedScanOutput::default();
  }

  let accepted = if accepted_paths.is_empty() {
    Vec::new()
  } else {
    let Ok(_permit) = manager.scan_semaphore.acquire().await else {
      return NestedScanOutput::default();
    };
    if is_cancelled(manager, req.cancel) {
      return NestedScanOutput::default();
    }
    let real_dir_arg = real_dir.clone();
    let blocking_res = tokio::task::spawn_blocking(move || {
      stat_accepted_entries(real_dir_arg.as_ref(), accepted_paths)
    })
    .await;
    drop(_permit);
    blocking_res.unwrap_or_default()
  };

  if is_cancelled(manager, req.cancel) {
    return NestedScanOutput::default();
  }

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
    let Some(mut dw) = manager.directories.get_mut(req.norm) else {
      return NestedScanOutput::default();
    };
    if is_cancelled(manager, req.cancel)
      || dw.scan_generation != req.generation
      || !dw.nested_watching
    {
      return NestedScanOutput::default();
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

  let mut children_to_scan = Vec::with_capacity(diff.new_child_dirs.len());
  for child_dir in diff.new_child_dirs {
    if !is_parent_child_active(manager, req.norm, &child_dir, req.generation, req.cancel) {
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
    if !is_parent_child_active(manager, req.norm, &child_dir, req.generation, req.cancel) {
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
    children_to_scan.push((child_dir, next_ancestry.clone()));
  }

  NestedScanOutput {
    events,
    child_dirs: children_to_scan,
    dir_read: true,
  }
}
