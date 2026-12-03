use std::{sync::Arc, time::SystemTime};

use rspack_paths::{InternedPath, InternedPathMap};
use rspack_util::time::system_time_to_millis;

use super::{ScannedEvent, fs::metadata_birthtime};
use crate::{
  FsEventKind,
  directory_watcher::{DirectoryWatcher, WatcherSubKind},
  time::metadata_mtime,
  watcher_manager::{WatcherManager, normalize_dir_path, os_dir_path},
};

#[derive(Clone)]
pub(super) struct WatchedTarget {
  pub(super) path: InternedPath,
  pub(super) has_file: bool,
  pub(super) has_missing: bool,
  pub(super) start_time: u64,
}

enum TargetStatResult {
  Absent,
  File {
    mtime: SystemTime,
  },
  Directory {
    birthtime: SystemTime,
    mtime: Option<SystemTime>,
  },
}

struct TargetScanGuard<'a> {
  manager: &'a Arc<WatcherManager>,
  norm: &'a InternedPath,
  scan_id: u64,
  active: bool,
}

impl<'a> TargetScanGuard<'a> {
  fn new(manager: &'a Arc<WatcherManager>, norm: &'a InternedPath, scan_id: u64) -> Self {
    Self {
      manager,
      norm,
      scan_id,
      active: true,
    }
  }

  fn disarm(&mut self) {
    self.active = false;
  }
}

impl Drop for TargetScanGuard<'_> {
  fn drop(&mut self) {
    if self.active
      && let Some(mut dw) = self.manager.directories.get_mut(self.norm)
    {
      dw.finish_target_scan(self.scan_id);
    }
  }
}

pub(super) fn collect_watched_targets(
  dw: &DirectoryWatcher,
  override_start: Option<u64>,
) -> Vec<WatchedTarget> {
  dw.watchers
    .iter()
    .filter(|(key, _)| *key != &dw.path)
    .filter_map(|(path, subs)| {
      let mut has_file = false;
      let mut has_missing = false;
      let mut min_start = u64::MAX;
      for sub in subs {
        match sub.kind {
          WatcherSubKind::File => has_file = true,
          WatcherSubKind::Missing => has_missing = true,
          WatcherSubKind::Directory => {}
        }
        min_start = min_start.min(sub.start_time);
      }
      (has_file || has_missing).then(|| WatchedTarget {
        path: path.clone(),
        has_file,
        has_missing,
        start_time: override_start.unwrap_or(min_start),
      })
    })
    .collect()
}

fn stat_watched_target(target: &WatchedTarget, follow_symlinks: bool) -> TargetStatResult {
  let os_path = os_dir_path(&target.path);
  let Ok(lstat) = std::fs::symlink_metadata(&os_path) else {
    return TargetStatResult::Absent;
  };
  if lstat.file_type().is_symlink() {
    if target.has_file {
      let meta = std::fs::metadata(&os_path).unwrap_or(lstat);
      return match metadata_mtime(&meta) {
        Some(mtime) => TargetStatResult::File { mtime },
        None => TargetStatResult::Absent,
      };
    }
    let Ok(target_meta) = std::fs::metadata(&os_path) else {
      return TargetStatResult::Absent;
    };
    if follow_symlinks && target_meta.is_dir() {
      return TargetStatResult::Directory {
        birthtime: metadata_birthtime(&target_meta),
        mtime: metadata_mtime(&target_meta),
      };
    }
    return match metadata_mtime(&target_meta) {
      Some(mtime) => TargetStatResult::File { mtime },
      None => TargetStatResult::Absent,
    };
  }

  if lstat.is_dir() {
    TargetStatResult::Directory {
      birthtime: metadata_birthtime(&lstat),
      mtime: metadata_mtime(&lstat),
    }
  } else {
    match metadata_mtime(&lstat) {
      Some(mtime) => TargetStatResult::File { mtime },
      None => TargetStatResult::Absent,
    }
  }
}

/// Non-context scan: NEVER calls `read_dir`; stats ONLY the explicitly
/// subscribed targets in `targets`.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
pub(super) async fn scan_target_list(
  manager: &Arc<WatcherManager>,
  norm: &InternedPath,
  scan_id: u64,
  targets: &[WatchedTarget],
  changed_since: Option<u64>,
  initial: bool,
) -> Vec<ScannedEvent> {
  if manager.is_closed() {
    return Vec::new();
  }

  let mut guard = {
    let Some(mut dw) = manager.directories.get_mut(norm) else {
      return Vec::new();
    };
    if !dw.matches_scan_id(scan_id) {
      return Vec::new();
    }
    dw.begin_target_scan();
    TargetScanGuard::new(manager, norm, scan_id)
  };

  let targets_owned = targets.to_vec();
  let follow_symlinks = manager.follow_symlinks;
  let results = tokio::task::spawn_blocking(move || {
    targets_owned
      .into_iter()
      .map(|target| {
        let stat = stat_watched_target(&target, follow_symlinks);
        (target, stat)
      })
      .collect::<Vec<_>>()
  })
  .await;

  let Ok(results) = results else {
    return Vec::new();
  };
  if manager.is_closed() {
    return Vec::new();
  }

  let mut events = Vec::new();
  let Some(mut dw) = manager.directories.get_mut(norm) else {
    return events;
  };
  if !dw.matches_scan_id(scan_id) {
    return events;
  }

  for (target, stat) in results {
    let has_file = dw.has_file_sub(&target.path);
    let has_missing = dw.has_missing_sub(&target.path);
    if !has_file && !has_missing {
      continue;
    }
    let norm_target = normalize_dir_path(&target.path);
    if dw.live_updated_during_scan.contains(&target.path)
      || dw.live_updated_during_scan.contains(&norm_target)
    {
      continue;
    }
    let since = changed_since.unwrap_or(target.start_time);
    match stat {
      TargetStatResult::Absent => {
        if has_file && !has_missing && dw.mark_missing_file_target(&target.path) {
          events.push(ScannedEvent {
            path: target.path,
            kind: FsEventKind::Remove,
          });
        }
      }
      TargetStatResult::Directory { birthtime, mtime } => {
        if let (_, Some(kind)) =
          dw.apply_scanned_directory(&target.path, birthtime, mtime, initial, Some(since), false)
        {
          events.push(ScannedEvent {
            path: target.path,
            kind,
          });
        }
      }
      TargetStatResult::File { mtime } => {
        if let Some(kind) =
          dw.apply_scanned_file(&target.path, mtime, initial, false, Some(since), false)
        {
          events.push(ScannedEvent {
            path: target.path,
            kind,
          });
        }
      }
    }
  }

  dw.finish_target_scan(scan_id);
  guard.disarm();

  events
}

/// Scans newly added explicit files and missing paths directly in their parent
/// `DirectoryWatcher`s without calling `read_dir` on non-context directories.
#[inline(never)]
pub(crate) async fn scan_added_targets(
  manager: &Arc<WatcherManager>,
  added_files: Vec<InternedPath>,
  added_missing: Vec<InternedPath>,
  start_time: SystemTime,
) -> Vec<ScannedEvent> {
  if added_files.is_empty() && added_missing.is_empty() {
    return Vec::new();
  }
  let start_ms = system_time_to_millis(start_time);
  let mut by_dir: InternedPathMap<InternedPathMap<WatchedTarget>> = Default::default();

  for path in added_files {
    let Some(owner) = DirectoryWatcher::owner(&path) else {
      continue;
    };
    let dir_targets = by_dir.entry(owner.clone()).or_default();
    dir_targets
      .entry(path.clone())
      .and_modify(|existing| existing.has_file = true)
      .or_insert_with(|| {
        let has_missing = manager
          .directories
          .get(&owner)
          .is_some_and(|dw| dw.has_missing_sub(&path));
        WatchedTarget {
          path,
          has_file: true,
          has_missing,
          start_time: start_ms,
        }
      });
  }

  for path in added_missing {
    let Some(owner) = DirectoryWatcher::owner(&path) else {
      continue;
    };
    let dir_targets = by_dir.entry(owner.clone()).or_default();
    dir_targets
      .entry(path.clone())
      .and_modify(|existing| existing.has_missing = true)
      .or_insert_with(|| {
        let has_file = manager
          .directories
          .get(&owner)
          .is_some_and(|dw| dw.has_file_sub(&path));
        WatchedTarget {
          path,
          has_file,
          has_missing: true,
          start_time: start_ms,
        }
      });
  }

  let mut events = Vec::new();
  for (owner, target_map) in by_dir {
    if manager.is_closed() {
      break;
    }
    let Some(scan_id) = manager.directories.get(&owner).map(|dw| dw.scan_id) else {
      continue;
    };
    let targets: Vec<WatchedTarget> = target_map.into_values().collect();
    let dir_events =
      scan_target_list(manager, &owner, scan_id, &targets, Some(start_ms), true).await;
    events.extend(dir_events);
  }
  events
}

/// When a directory moves or appears at `root`, check any non-context
/// `DirectoryWatcher` at or below `root` and report watched `File`/`Missing`
/// targets that materialized on disk without calling `read_dir`.
#[inline(never)]
pub(crate) async fn scan_recovered_targets(
  manager: &Arc<WatcherManager>,
  root: &InternedPath,
) -> Vec<ScannedEvent> {
  let norm_root = normalize_dir_path(root);
  let candidate_dirs: Vec<(InternedPath, Vec<WatchedTarget>)> = manager
    .directories
    .iter()
    .filter(|entry| {
      let dw = entry.value();
      !dw.nested_watching && (dw.path == norm_root || dw.path.starts_with(&norm_root))
    })
    .filter_map(|entry| {
      let dw = entry.value();
      let targets = collect_watched_targets(dw, Some(0));
      (!targets.is_empty()).then(|| (dw.path.clone(), targets))
    })
    .collect();

  let mut events = Vec::new();
  for (dir, targets) in candidate_dirs {
    if manager.is_closed() {
      break;
    }
    let Some(scan_id) = manager.directories.get(&dir).map(|dw| dw.scan_id) else {
      continue;
    };
    let dir_events = scan_target_list(manager, &dir, scan_id, &targets, Some(0), false).await;
    events.extend(dir_events);
  }
  events
}
