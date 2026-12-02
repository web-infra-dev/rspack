mod fs;
mod targets;

use std::{
  collections::VecDeque,
  path::PathBuf,
  sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
  },
  time::Duration,
};

use rspack_paths::{InternedPath, InternedPathSet};
use rspack_util::time::current_time;
pub(crate) use targets::{scan_added_targets, scan_recovered_targets};
use tokio::sync::Notify;

use self::{
  fs::{
    DirPathsResult, EBUSY_MAX_RETRIES, ScannedEntryKind, is_retryable_ebusy,
    read_single_directory_paths, stat_accepted_entries,
  },
  targets::{WatchedTarget, collect_watched_targets, scan_target_list},
};
use crate::{
  FsEventKind, USE_DIRECTORY_WATCHES,
  directory_watcher::DirectoryWatcher,
  disk_watcher::DiskWatcher,
  time::{ReportedBaseline, disk_mtime, mtime_accuracy, mtime_safe_time},
  watcher_manager::{WatcherManager, normalize_dir_path, os_dir_path},
};

pub(crate) enum WatchDirsTarget<'a> {
  None,
  Disk(&'a Arc<Mutex<DiskWatcher>>),
}

#[derive(Debug, Clone)]
pub(crate) struct ScannedEvent {
  pub(crate) path: InternedPath,
  pub(crate) kind: FsEventKind,
}

pub(crate) struct SingleScanOutput {
  pub(crate) events: Vec<ScannedEvent>,
  pub(crate) child_dirs: Vec<(InternedPath, Vec<PathBuf>)>,
}

enum ScanAcquire {
  Acquired {
    generation: u64,
    cancel: Arc<AtomicBool>,
    nested: bool,
    targets: Vec<WatchedTarget>,
    has_explicit_dir: bool,
    effective_since: Option<u64>,
  },
  Busy(Option<Arc<Notify>>),
}

enum ScanFinish {
  Rerun(bool),
  Done(Option<Arc<Notify>>),
}

/// Reserved extension point for PR 10 polling mode (`poll` timers reschedule
/// `scan_directory(initial = false)` from here without `WatchEventSource`).
#[inline]
fn on_scan_finished(_dir: &InternedPath) {}

#[inline(never)]
fn watch_dirs(target: &WatchDirsTarget<'_>, dirs: &[InternedPath], manager: &WatcherManager) {
  if !USE_DIRECTORY_WATCHES || dirs.is_empty() || manager.is_closed() {
    return;
  }
  if let WatchDirsTarget::Disk(disk_watcher) = target {
    let mut guard = disk_watcher.lock().expect("lock disk watcher");
    if manager.is_closed() {
      return;
    }
    let active_dirs: Vec<InternedPath> = dirs
      .iter()
      .filter(|dir| {
        manager
          .directories
          .get(*dir)
          .is_some_and(|dw| dw.nested_watching)
      })
      .cloned()
      .collect();
    guard.watch_additional(active_dirs);
  }
}

/// Scans a single `DirectoryWatcher` autonomously:
/// - `nested_watching == true`: single-level `read_dir` + direct child stat,
///   spawning child `DirectoryWatcher`s for discovered subdirectories.
/// - `nested_watching == false`: NEVER calls `read_dir`; only `lstat`s the
///   explicitly subscribed direct targets in `dw.watchers`.
#[inline(never)]
pub(crate) async fn scan_directory(
  manager: &Arc<WatcherManager>,
  dir: &InternedPath,
  mut initial: bool,
  observed: bool,
  changed_since: Option<u64>,
  ancestry: &[PathBuf],
) -> SingleScanOutput {
  let norm = normalize_dir_path(dir);
  let mut all_events = Vec::new();
  let mut all_children = Vec::new();
  let mut active_generation: Option<u64> = None;

  loop {
    if manager.is_closed() {
      break;
    }

    let acquired = {
      let Some(mut dw) = manager.directories.get_mut(&norm) else {
        break;
      };
      if let Some(expected_gen) = active_generation {
        if dw.scan_generation != expected_gen {
          ScanAcquire::Busy(None)
        } else {
          if dw.active_target_scans == 0 {
            dw.live_updated_during_scan.clear();
          }
          let targets = collect_watched_targets(&dw, None);
          let explicit_since = changed_since.or_else(|| dw.min_directory_start_time());
          ScanAcquire::Acquired {
            generation: dw.scan_generation,
            cancel: Arc::clone(&dw.cancel_flag),
            nested: dw.nested_watching,
            targets,
            has_explicit_dir: dw.has_explicit_directory_sub(),
            effective_since: explicit_since,
          }
        }
      } else if dw.scanning {
        dw.scan_again = true;
        if initial {
          dw.scan_again_initial = true;
        }
        ScanAcquire::Busy(initial.then(|| Arc::clone(&dw.scan_notify)))
      } else {
        dw.scanning = true;
        dw.scan_again = false;
        dw.scan_again_initial = false;
        if dw.active_target_scans == 0 {
          dw.live_updated_during_scan.clear();
        }
        active_generation = Some(dw.scan_generation);

        let targets = collect_watched_targets(&dw, None);
        let explicit_since = changed_since.or_else(|| dw.min_directory_start_time());
        ScanAcquire::Acquired {
          generation: dw.scan_generation,
          cancel: Arc::clone(&dw.cancel_flag),
          nested: dw.nested_watching,
          targets,
          has_explicit_dir: dw.has_explicit_directory_sub(),
          effective_since: explicit_since,
        }
      }
    };

    let (generation, cancel, nested, targets, has_explicit_dir, effective_since) = match acquired {
      ScanAcquire::Acquired {
        generation,
        cancel,
        nested,
        targets,
        has_explicit_dir,
        effective_since,
      } => (
        generation,
        cancel,
        nested,
        targets,
        has_explicit_dir,
        effective_since,
      ),
      ScanAcquire::Busy(Some(notify)) => {
        let notified = notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let still_scanning =
          !manager.is_closed() && manager.directories.get(&norm).is_some_and(|dw| dw.scanning);
        if still_scanning {
          notified.await;
        }
        continue;
      }
      ScanAcquire::Busy(None) => break,
    };

    if cancel.load(Ordering::Acquire) || manager.is_closed() {
      finish_scan_flag(manager, &norm, generation);
      break;
    }

    if nested {
      let (events, children) = scan_nested_directory(
        manager,
        &norm,
        generation,
        &cancel,
        initial,
        observed,
        effective_since,
        has_explicit_dir,
        &targets,
        ancestry,
      )
      .await;
      all_events.extend(events);
      all_children.extend(children);
    } else if !targets.is_empty() {
      let events = scan_target_list(
        manager,
        &norm,
        generation,
        &cancel,
        &targets,
        changed_since,
        false,
      )
      .await;
      all_events.extend(events);
    }

    let finish = manager.directories.get_mut(&norm).map(|mut dw| {
      if dw.scan_generation != generation {
        return ScanFinish::Done(None);
      }
      if dw.scan_again && !manager.is_closed() {
        let next_initial = dw.scan_again_initial;
        dw.scan_again = false;
        dw.scan_again_initial = false;
        ScanFinish::Rerun(next_initial)
      } else {
        dw.scanning = false;
        dw.initial_scan = false;
        dw.initial_scan_finished = current_time();
        if dw.active_target_scans == 0 {
          dw.live_updated_during_scan.clear();
        }
        ScanFinish::Done(Some(Arc::clone(&dw.scan_notify)))
      }
    });

    match finish {
      Some(ScanFinish::Rerun(next_initial)) => {
        initial = next_initial;
        continue;
      }
      Some(ScanFinish::Done(Some(notify))) => {
        notify.notify_waiters();
      }
      _ => {}
    }

    on_scan_finished(&norm);
    break;
  }

  SingleScanOutput {
    events: all_events,
    child_dirs: all_children,
  }
}

fn finish_scan_flag(manager: &WatcherManager, norm: &InternedPath, generation: u64) {
  let notify = manager.directories.get_mut(norm).and_then(|mut dw| {
    if dw.scan_generation == generation {
      dw.scanning = false;
      if dw.active_target_scans == 0 {
        dw.live_updated_during_scan.clear();
      }
      Some(Arc::clone(&dw.scan_notify))
    } else {
      None
    }
  });
  if let Some(notify) = notify {
    notify.notify_waiters();
  }
}

fn is_parent_scan_active(
  manager: &WatcherManager,
  norm: &InternedPath,
  generation: u64,
  cancel: &AtomicBool,
) -> bool {
  !cancel.load(Ordering::Acquire)
    && !manager.is_closed()
    && manager
      .directories
      .get(norm)
      .is_some_and(|dw| dw.scan_generation == generation && dw.nested_watching && dw.exists_on_disk)
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
async fn scan_nested_directory(
  manager: &Arc<WatcherManager>,
  norm: &InternedPath,
  generation: u64,
  cancel: &Arc<AtomicBool>,
  initial: bool,
  observed: bool,
  changed_since: Option<u64>,
  has_explicit_dir: bool,
  targets: &[WatchedTarget],
  ancestry: &[PathBuf],
) -> (Vec<ScannedEvent>, Vec<(InternedPath, Vec<PathBuf>)>) {
  let follow_symlinks = manager.follow_symlinks;
  let dir_clone = norm.clone();
  let ancestry_clone = ancestry.to_vec();

  let paths_result = {
    let mut attempt = 0u32;
    loop {
      if cancel.load(Ordering::Acquire) || manager.is_closed() {
        return (Vec::new(), Vec::new());
      }
      let Ok(_permit) = manager.scan_semaphore.acquire().await else {
        return (Vec::new(), Vec::new());
      };
      if cancel.load(Ordering::Acquire) || manager.is_closed() {
        return (Vec::new(), Vec::new());
      }

      let dir_arg = dir_clone.clone();
      let ancestry_arg = ancestry_clone.clone();
      let blocking_res = tokio::task::spawn_blocking(move || {
        read_single_directory_paths(&dir_arg, follow_symlinks, &ancestry_arg)
      })
      .await;
      drop(_permit);

      match blocking_res {
        Ok(Ok(result)) => break result,
        Ok(Err(err)) if is_retryable_ebusy(&err) && attempt < EBUSY_MAX_RETRIES => {
          attempt += 1;
          tokio::time::sleep(Duration::from_millis(50 * u64::from(attempt))).await;
        }
        Ok(Err(_)) | Err(_) => break DirPathsResult::Absent,
      }
    }
  };

  if cancel.load(Ordering::Acquire) || manager.is_closed() {
    return (Vec::new(), Vec::new());
  }

  let (real_dir, dir_mtime, raw_paths) = match paths_result {
    DirPathsResult::Absent => {
      let mut events = Vec::new();
      let still_valid = !cancel.load(Ordering::Acquire)
        && !manager.is_closed()
        && manager
          .directories
          .get(norm)
          .is_some_and(|dw| dw.scan_generation == generation && dw.nested_watching);
      if !still_valid {
        return (events, Vec::new());
      }
      manager.handle_directory_removed(norm);
      let is_also_missing = DirectoryWatcher::owner(norm)
        .and_then(|parent| manager.directories.get(&parent))
        .is_some_and(|parent_dw| parent_dw.has_missing_sub(norm));
      if initial && has_explicit_dir && !is_also_missing {
        if !os_dir_path(norm).exists() {
          events.push(ScannedEvent {
            path: norm.clone(),
            kind: FsEventKind::Remove,
          });
        } else if let Some(mtime) = disk_mtime(norm) {
          mtime_accuracy(mtime);
          if changed_since.is_some_and(|since| mtime_safe_time(mtime) >= since) {
            events.push(ScannedEvent {
              path: norm.clone(),
              kind: FsEventKind::Change,
            });
          }
        }
      }
      return (events, Vec::new());
    }
    DirPathsResult::Paths {
      real_dir,
      dir_mtime,
      paths,
    } => (real_dir, dir_mtime, paths),
  };

  let watched_set: InternedPathSet = targets.iter().map(|t| t.path.clone()).collect();

  // Filter ignored entries WITHOUT holding any DashMap lock or semaphore permit,
  // before reading per-entry mtime (#80).
  let mut accepted_paths = Vec::with_capacity(raw_paths.len());
  for path in raw_paths {
    if cancel.load(Ordering::Acquire) || manager.is_closed() {
      return (Vec::new(), Vec::new());
    }
    if !watched_set.contains(&path) && manager.is_ignored_path(path.as_ref()).await {
      continue;
    }
    accepted_paths.push(path);
  }

  if cancel.load(Ordering::Acquire) || manager.is_closed() {
    return (Vec::new(), Vec::new());
  }

  let accepted = if accepted_paths.is_empty() {
    Vec::new()
  } else {
    let Ok(_permit) = manager.scan_semaphore.acquire().await else {
      return (Vec::new(), Vec::new());
    };
    if cancel.load(Ordering::Acquire) || manager.is_closed() {
      return (Vec::new(), Vec::new());
    }
    let real_dir_arg = real_dir.clone();
    let blocking_res = tokio::task::spawn_blocking(move || {
      stat_accepted_entries(real_dir_arg.as_ref(), accepted_paths)
    })
    .await;
    drop(_permit);
    blocking_res.unwrap_or_default()
  };

  if cancel.load(Ordering::Acquire) || manager.is_closed() {
    return (Vec::new(), Vec::new());
  }

  let mut events = Vec::new();
  if let Some(mtime) = dir_mtime {
    mtime_accuracy(mtime);
    if initial
      && has_explicit_dir
      && changed_since.is_some_and(|since| mtime_safe_time(mtime) >= since)
    {
      events.push(ScannedEvent {
        path: norm.clone(),
        kind: FsEventKind::Change,
      });
    }
  }
  let mut new_child_dirs = Vec::new();
  let mut removed_subdirs = Vec::new();
  let mut seen_paths = InternedPathSet::default();
  let mut next_ancestry = ancestry.to_vec();
  if let Some(real) = real_dir {
    next_ancestry.push(real);
  }

  {
    let Some(mut dw) = manager.directories.get_mut(norm) else {
      return (Vec::new(), Vec::new());
    };
    if cancel.load(Ordering::Acquire)
      || manager.is_closed()
      || dw.scan_generation != generation
      || !dw.nested_watching
    {
      return (Vec::new(), Vec::new());
    }
    dw.exists_on_disk = true;
    manager.absent_dws.remove(norm);

    for entry in accepted {
      seen_paths.insert(entry.path.clone());
      let is_file_sub = dw.has_file_sub(&entry.path);
      let is_missing_sub = dw.has_missing_sub(&entry.path);
      let target_since = if is_file_sub || is_missing_sub {
        let sub_start = dw
          .watchers
          .get(&entry.path)
          .and_then(|subs| subs.iter().map(|s| s.start_time).min());
        match (sub_start, changed_since) {
          (Some(a), Some(b)) => Some(a.min(b)),
          (a, b) => a.or(b),
        }
      } else {
        changed_since
      };

      match entry.kind {
        ScannedEntryKind::Directory { birthtime, mtime } => {
          if let Some(m) = mtime {
            mtime_accuracy(m);
          }
          let dir_changed = (!initial && is_missing_sub)
            || target_since.is_some_and(|since| mtime_safe_time(birthtime) >= since);
          let baseline_mtime = if dir_changed { mtime } else { None };
          let subdir_norm = normalize_dir_path(&entry.path);
          let added = dw.set_directory(&subdir_norm, birthtime, baseline_mtime, initial);
          if added || initial {
            new_child_dirs.push(subdir_norm);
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
        ScannedEntryKind::File { mtime } => {
          if dw.live_updated_during_scan.contains(&entry.path) {
            continue;
          }
          let effective_mtime = if is_file_sub {
            disk_mtime(&entry.path).unwrap_or(mtime)
          } else {
            mtime
          };
          dw.set_file_time(&entry.path, effective_mtime, !observed, true);
          dw.context_files.insert(entry.path.clone());

          let file_changed =
            target_since.is_some_and(|since| mtime_safe_time(effective_mtime) >= since);
          if is_file_sub {
            let record = dw.files.entry(entry.path.clone()).or_default();
            let live_appeared =
              !initial && record.reported != ReportedBaseline::Present(effective_mtime);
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
            if file_changed || !initial {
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
      dw.set_missing(&stale, initial);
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
      dw.set_missing(&stale_dir, initial);
      removed_subdirs.push(stale_dir);
    }

    for target in targets {
      if dw.has_file_sub(&target.path)
        && !dw.has_missing_sub(&target.path)
        && !seen_paths.contains(&target.path)
        && !dw.live_updated_during_scan.contains(&target.path)
      {
        let already_absent = dw
          .files
          .get(&target.path)
          .is_some_and(|rec| rec.reported == ReportedBaseline::Absent);
        if !already_absent {
          let record = dw.files.entry(target.path.clone()).or_default();
          record.time = None;
          record.reported = ReportedBaseline::Absent;
          events.push(ScannedEvent {
            path: target.path.clone(),
            kind: FsEventKind::Remove,
          });
        }
      }
    }
  }

  for stale_dir in removed_subdirs {
    manager.handle_directory_removed(&stale_dir);
  }

  let mut children_to_scan = Vec::with_capacity(new_child_dirs.len());
  for child_dir in new_child_dirs {
    if !is_parent_scan_active(manager, norm, generation, cancel) {
      break;
    }
    {
      let mut child = manager.watcher_mut(&child_dir);
      child.parent_context = Some(norm.clone());
      child.exists_on_disk = true;
      child.set_nested_watching(true);
    }
    if !is_parent_scan_active(manager, norm, generation, cancel) {
      let should_cleanup = manager.is_closed()
        || !manager.directories.get(norm).is_some_and(|dw| {
          dw.nested_watching && dw.exists_on_disk && dw.directories.contains(&child_dir)
        });
      if should_cleanup {
        manager.unsubscribe_parents(vec![child_dir]);
      }
      break;
    }
    manager.absent_dws.remove(&child_dir);
    children_to_scan.push((child_dir, next_ancestry.clone()));
  }

  (events, children_to_scan)
}

/// Drives single-directory scans across a root list and any discovered child
/// directories (`nested_watching == true`) in BFS waves.
#[inline(never)]
pub(crate) async fn scan_directory_tree(
  manager: &Arc<WatcherManager>,
  roots: Vec<InternedPath>,
  initial: bool,
  observed: bool,
  changed_since: Option<u64>,
  watch_target: WatchDirsTarget<'_>,
) -> Vec<ScannedEvent> {
  let mut events = Vec::new();
  let normalized_roots: Vec<InternedPath> = roots.iter().map(normalize_dir_path).collect();
  let watch_roots: Vec<InternedPath> = normalized_roots
    .iter()
    .filter(|dir| {
      manager
        .directories
        .get(*dir)
        .is_some_and(|dw| dw.nested_watching)
    })
    .cloned()
    .collect();
  watch_dirs(&watch_target, &watch_roots, manager);
  if manager.is_closed() {
    return events;
  }

  const MAX_TREE_SCAN_CONCURRENCY: usize = 8;

  let mut queue: VecDeque<(InternedPath, Vec<PathBuf>, bool)> = normalized_roots
    .into_iter()
    .map(|root| (root, Vec::new(), observed))
    .collect();
  let mut in_flight: tokio::task::JoinSet<SingleScanOutput> = tokio::task::JoinSet::new();

  while !queue.is_empty() || !in_flight.is_empty() {
    if manager.is_closed() {
      in_flight.abort_all();
      break;
    }
    while in_flight.len() < MAX_TREE_SCAN_CONCURRENCY
      && let Some((dir, ancestry, dir_observed)) = queue.pop_front()
    {
      let manager = Arc::clone(manager);
      in_flight.spawn(async move {
        scan_directory(
          &manager,
          &dir,
          initial,
          dir_observed,
          changed_since,
          &ancestry,
        )
        .await
      });
    }
    let Some(res) = in_flight.join_next().await else {
      break;
    };
    let Ok(out) = res else {
      continue;
    };
    events.extend(out.events);
    if !out.child_dirs.is_empty() {
      let active_children: Vec<(InternedPath, Vec<PathBuf>)> = out
        .child_dirs
        .into_iter()
        .filter(|(child_dir, _)| {
          !manager.is_closed()
            && manager
              .directories
              .get(child_dir)
              .is_some_and(|dw| dw.nested_watching)
        })
        .collect();
      if !active_children.is_empty() {
        let child_paths: Vec<InternedPath> =
          active_children.iter().map(|(d, _)| d.clone()).collect();
        watch_dirs(&watch_target, &child_paths, manager);
        if manager.is_closed() {
          in_flight.abort_all();
          break;
        }
        for (child_dir, child_ancestry) in active_children {
          if manager
            .directories
            .get(&child_dir)
            .is_some_and(|dw| dw.nested_watching)
          {
            queue.push_back((child_dir, child_ancestry, false));
          }
        }
      }
    }
  }

  events
}
