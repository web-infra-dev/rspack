use std::{
  sync::{Arc, Mutex},
  time::UNIX_EPOCH,
};

use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};

use super::associations::{
  PresentPathKind, UniqueEvents, collect_present_associations, collect_scanned_discoveries,
};
use crate::{
  EventBatch, FsEventKind,
  analyzer::{Analyzer, RecommendedAnalyzer},
  directory_watcher::DirectoryWatcher,
  disk_watcher::DiskWatcher,
  scan::{DirWatchHook, ScannedEvent, scan_directory_tree},
  time::metadata_mtime,
  watcher_manager::{WatcherManager, nearest_existing_dir, normalize_dir_path, os_dir_path},
};

const MAX_STEP_ATTEMPTS: usize = 8;

/// Walks top-down from `base` (exclusive, already checked by the caller) to
/// `target` (inclusive). If any intermediate directory in `(base, target]` is
/// ignored, stops before it and returns `(parent_of_ignored, true)` so recovery
/// never installs watches or scans inside an ignored subtree.
async fn clamp_at_ignored_dir(
  manager: &WatcherManager,
  base: &InternedPath,
  target: InternedPath,
) -> (InternedPath, bool) {
  if manager.has_no_ignored() || target == *base || !target.starts_with(base) {
    return (target, false);
  }

  let mut chain = Vec::new();
  let mut cursor = target.clone();
  while cursor != *base && cursor.starts_with(base) {
    chain.push(cursor.clone());
    let Some(parent) = DirectoryWatcher::owner(&cursor) else {
      break;
    };
    cursor = parent;
  }

  let mut last_allowed = base.clone();
  for dir in chain.into_iter().rev() {
    if manager.is_ignored_path(dir.as_ref()).await {
      return (last_allowed, true);
    }
    last_allowed = dir;
  }

  (target, false)
}

struct StepWatchOutcome {
  reached_target: bool,
  advanced_past_base: bool,
  blocked_by_ignored: bool,
}

/// Arms a non-recursive watch on the nearest existing ancestor of `dir` without
/// crossing any directory below `base` matched by `manager.is_ignored_path`,
/// re-checking in a bounded loop so directories created concurrently
/// (e.g. `mkdir -p a/b/c`) advance immediately without missing an event.
async fn step_absent_dir_watch(
  manager: &WatcherManager,
  base: &InternedPath,
  dir: &InternedPath,
  watch_hook: Option<&dyn DirWatchHook>,
) -> StepWatchOutcome {
  let mut last_watched: Option<InternedPath> = None;
  let mut advanced_past_base = false;
  for _ in 0..MAX_STEP_ATTEMPTS {
    let Some(nearest) = nearest_existing_dir(dir) else {
      return StepWatchOutcome {
        reached_target: false,
        advanced_past_base,
        blocked_by_ignored: false,
      };
    };
    let (allowed, blocked) = clamp_at_ignored_dir(manager, base, nearest).await;
    if last_watched.as_ref() != Some(&allowed) {
      if let Some(hook) = watch_hook {
        hook.watch_dirs(std::slice::from_ref(&allowed));
      }
      if allowed != *base {
        advanced_past_base = true;
      }
      last_watched = Some(allowed.clone());
    }
    if blocked {
      return StepWatchOutcome {
        reached_target: false,
        advanced_past_base,
        blocked_by_ignored: true,
      };
    }
    if allowed == *dir {
      return StepWatchOutcome {
        reached_target: true,
        advanced_past_base,
        blocked_by_ignored: false,
      };
    }
    let Some(rechecked) = nearest_existing_dir(dir) else {
      return StepWatchOutcome {
        reached_target: false,
        advanced_past_base,
        blocked_by_ignored: false,
      };
    };
    if rechecked == allowed {
      return StepWatchOutcome {
        reached_target: false,
        advanced_past_base,
        blocked_by_ignored: false,
      };
    }
  }
  if !os_dir_path(dir).is_dir() {
    return StepWatchOutcome {
      reached_target: false,
      advanced_past_base,
      blocked_by_ignored: false,
    };
  }
  let (_, blocked) = clamp_at_ignored_dir(manager, base, dir.clone()).await;
  StepWatchOutcome {
    reached_target: !blocked,
    advanced_past_base,
    blocked_by_ignored: blocked,
  }
}

fn deepest_watched_ancestor_and_child(
  dir: &InternedPath,
  watched_paths: &InternedPathSet,
) -> Option<(InternedPath, InternedPath)> {
  let mut child = dir.clone();
  while let Some(parent) = DirectoryWatcher::owner(&child) {
    if watched_paths.contains(&parent) {
      return Some((parent, child));
    }
    child = parent;
  }
  None
}

/// Closes the initial-watch race window on directory-watch platforms:
/// if an intermediate directory below the analyzed ancestor appeared before
/// `disk_watcher.watch` armed the kernel watch on that ancestor, no creation
/// event will arrive for it. Recheck each newly queued absent directory's
/// immediate child under its watched ancestor, step watches forward, and drop
/// directories blocked by an ignored intermediate ancestor so the subsequent
/// initial scan does not arm watches beneath an ignored subtree.
pub(crate) async fn reconcile_initial_absent_dir_watches(
  manager: &Arc<WatcherManager>,
  analyzer: &Arc<RecommendedAnalyzer>,
  disk_watcher: &Arc<Mutex<DiskWatcher>>,
  watched_paths: &InternedPathSet,
  dirs_to_scan: &mut Vec<InternedPath>,
) {
  let watch_hook: &dyn DirWatchHook = disk_watcher.as_ref();
  let mut child_exists: InternedPathMap<bool> = InternedPathMap::default();
  let mut invalidated: InternedPathSet = InternedPathSet::default();
  let mut blocked_dirs: InternedPathSet = InternedPathSet::default();
  for dir in dirs_to_scan.iter() {
    if manager.is_closed() {
      break;
    }
    if watched_paths.contains(dir) {
      continue;
    }
    let Some((base, next_child)) = deepest_watched_ancestor_and_child(dir, watched_paths) else {
      continue;
    };
    let appeared = *child_exists
      .entry(next_child.clone())
      .or_insert_with(|| os_dir_path(&next_child).is_dir());
    if !appeared {
      continue;
    }
    let outcome = step_absent_dir_watch(manager, &base, dir, Some(watch_hook)).await;
    if outcome.advanced_past_base && invalidated.insert(next_child.clone()) {
      analyzer.invalidate_path(&next_child);
    }
    if outcome.blocked_by_ignored {
      blocked_dirs.insert(dir.clone());
    }
  }
  if !blocked_dirs.is_empty() {
    dirs_to_scan.retain(|dir| !blocked_dirs.contains(dir));
  }
}

#[derive(Default)]
pub(super) struct RecoveryAccumulator {
  pub(super) recovered: UniqueEvents,
  pub(super) dependencies: EventBatch,
}

impl RecoveryAccumulator {
  fn record_scanned(&mut self, manager: &WatcherManager, scanned: Vec<ScannedEvent>) {
    collect_scanned_discoveries(
      manager,
      scanned,
      &mut self.recovered,
      &mut self.dependencies,
    );
  }

  fn record_reappeared_entries(&mut self, manager: &WatcherManager, scanned: Vec<ScannedEvent>) {
    for ev in scanned {
      let ev_kind = if ev.kind == FsEventKind::Change
        && DirectoryWatcher::owner(&ev.path)
          .and_then(|owner_dir| manager.directories.get(&owner_dir))
          .is_some_and(|dw| {
            dw.entry_subscribers().has_missing(&ev.path)
              && !dw.entry_subscribers().has_file(&ev.path)
          }) {
        FsEventKind::Create
      } else {
        ev.kind
      };
      let assoc = collect_present_associations(
        manager,
        &ev.path,
        &normalize_dir_path(&ev.path),
        PresentPathKind::FILE,
        ev_kind,
        None,
      );
      if !assoc.dependencies.is_empty() {
        for raw_ev in assoc.raw {
          self.recovered.push(raw_ev.path, raw_ev.kind);
        }
        self.dependencies.extend(assoc.dependencies);
      }
    }
  }
}

pub(super) async fn scan_new_subdir(
  manager: &Arc<WatcherManager>,
  norm: &InternedPath,
  disk_watcher: Option<&Arc<Mutex<DiskWatcher>>>,
  acc: &mut RecoveryAccumulator,
) {
  let watch_hook = disk_watcher.map(|dw| dw.as_ref() as &dyn DirWatchHook);
  let scanned = scan_directory_tree(manager, vec![norm.clone()], false, watch_hook).await;
  acc.record_scanned(manager, scanned);
}

/// Recover any absent explicit directories at or below `norm` (e.g. parent
/// directory moved back into place, or explicit directory symlink appeared).
/// O(1) when `absent_dws` is empty.
pub(super) async fn recover_absent_explicit_dirs(
  manager: &Arc<WatcherManager>,
  norm: &InternedPath,
  disk_watcher: Option<&Arc<Mutex<DiskWatcher>>>,
  acc: &mut RecoveryAccumulator,
) {
  if manager.absent_dws.is_empty() {
    return;
  }
  let candidate_dirs: Vec<InternedPath> = manager
    .absent_dws
    .iter()
    .filter(|entry| {
      let candidate = entry.key();
      *candidate == *norm || candidate.starts_with(norm)
    })
    .map(|entry| entry.key().clone())
    .collect();
  let watch_hook = disk_watcher.map(|dw| dw.as_ref() as &dyn DirWatchHook);
  for dir in candidate_dirs {
    if manager.is_closed() {
      break;
    }
    if !step_absent_dir_watch(manager, norm, &dir, watch_hook)
      .await
      .reached_target
    {
      continue;
    }
    if !reattach_absent_explicit_dir(manager, &dir) {
      continue;
    }
    let scanned = scan_directory_tree(manager, vec![dir], false, watch_hook).await;
    acc.record_scanned(manager, scanned);
  }
}

fn reattach_absent_explicit_dir(manager: &WatcherManager, dir: &InternedPath) -> bool {
  let still_explicit = manager
    .directories
    .get(dir)
    .is_some_and(|dw| dw.has_explicit_directory_sub());
  if !still_explicit {
    return false;
  }
  manager.absent_dws.remove(dir);
  let dir_lstat = std::fs::symlink_metadata(os_dir_path(dir).as_ref()).ok();
  let dir_is_symlink = dir_lstat
    .as_ref()
    .is_some_and(|meta| meta.file_type().is_symlink());
  let mut linked_parent = None;
  if !dir_is_symlink
    && let Some(parent) = DirectoryWatcher::owner(dir)
    && let Some(mut parent_dw) = manager.directories.get_mut(&parent)
    && parent_dw.nested_watching
  {
    let birthtime = dir_lstat
      .as_ref()
      .and_then(|meta| meta.created().or_else(|_| meta.modified()).ok())
      .unwrap_or(UNIX_EPOCH);
    let mtime = dir_lstat.as_ref().and_then(metadata_mtime);
    parent_dw.set_directory(dir, birthtime, mtime, false);
    parent_dw.scan_mut().record_live_update(dir);
    linked_parent = Some(parent);
  }
  if let Some(mut dw) = manager.directories.get_mut(dir) {
    if let Some(parent) = linked_parent {
      dw.attach_parent_context(parent);
    } else {
      dw.mark_exists_on_disk(true);
    }
  } else {
    return false;
  }
  !(dir_is_symlink && !manager.attach_symlink_parent_watch(dir, true))
}

pub(super) async fn arm_removed_dir_recovery(
  manager: &Arc<WatcherManager>,
  base: &InternedPath,
  retained_dirs: Vec<InternedPath>,
  is_scan: bool,
  disk_watcher: Option<&Arc<Mutex<DiskWatcher>>>,
  acc: &mut RecoveryAccumulator,
) {
  let watch_hook = disk_watcher.map(|dw| dw.as_ref() as &dyn DirWatchHook);
  let mut seen = InternedPathSet::default();
  for dir in retained_dirs {
    if manager.is_closed() || !seen.insert(dir.clone()) {
      continue;
    }
    if !step_absent_dir_watch(manager, base, &dir, watch_hook)
      .await
      .reached_target
    {
      continue;
    }
    if is_scan {
      continue;
    }
    if manager.absent_dws.contains(&dir) && reattach_absent_explicit_dir(manager, &dir) {
      let scanned = scan_directory_tree(manager, vec![dir], false, watch_hook).await;
      acc.record_scanned(manager, scanned);
    } else if manager
      .directories
      .get(&dir)
      .is_some_and(|dw| !dw.nested_watching && dw.has_any_subscriber())
    {
      let scanned = scan_directory_tree(manager, vec![dir], false, watch_hook).await;
      acc.record_reappeared_entries(manager, scanned);
    }
  }
}

/// If a directory moved or appeared into place, recover watched non-nested
/// and nested directories below it by re-scanning their entries.
pub(super) async fn recover_reappeared_subtrees(
  manager: &Arc<WatcherManager>,
  norm: &InternedPath,
  already_scanned_new_subdir: bool,
  disk_watcher: Option<&Arc<Mutex<DiskWatcher>>>,
  acc: &mut RecoveryAccumulator,
) {
  let watch_hook = disk_watcher.map(|dw| dw.as_ref() as &dyn DirWatchHook);
  let candidate_dirs: Vec<InternedPath> = manager
    .directories
    .iter()
    .filter(|entry| {
      let dw = entry.value();
      !dw.nested_watching
        && dw.has_any_subscriber()
        && (dw.path == *norm || dw.path.starts_with(norm))
    })
    .map(|entry| entry.key().clone())
    .collect();
  let mut existing_candidates = Vec::new();
  for dir in candidate_dirs {
    if manager.is_closed() {
      break;
    }
    if step_absent_dir_watch(manager, norm, &dir, watch_hook)
      .await
      .reached_target
    {
      existing_candidates.push(dir);
    }
  }
  if !existing_candidates.is_empty() {
    let scanned = scan_directory_tree(manager, existing_candidates, false, watch_hook).await;
    acc.record_reappeared_entries(manager, scanned);
  }
  if !already_scanned_new_subdir {
    let nested_candidates: Vec<InternedPath> = manager
      .directories
      .iter()
      .filter(|entry| {
        let dw = entry.value();
        dw.nested_watching && (dw.path == *norm || dw.path.starts_with(norm))
      })
      .map(|entry| entry.key().clone())
      .collect();
    let mut allowed_nested = Vec::new();
    for dir in nested_candidates {
      if manager.is_closed() {
        break;
      }
      if !os_dir_path(&dir).is_dir() {
        continue;
      }
      let (_, blocked) = clamp_at_ignored_dir(manager, norm, dir.clone()).await;
      if !blocked {
        allowed_nested.push(dir);
      }
    }
    if !allowed_nested.is_empty() {
      let scanned = scan_directory_tree(manager, allowed_nested, false, watch_hook).await;
      acc.record_scanned(manager, scanned);
    }
  }
}
