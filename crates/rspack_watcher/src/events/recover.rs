use std::{
  sync::{Arc, Mutex},
  time::UNIX_EPOCH,
};

use rspack_paths::InternedPath;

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
  watcher_manager::{WatcherManager, normalize_dir_path, os_dir_path},
};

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
  let scanned = scan_directory_tree(manager, &[], std::slice::from_ref(norm), watch_hook).await;
  acc.record_scanned(manager, scanned);
}

fn reattach_directory(manager: &WatcherManager, dir: &InternedPath, explicit: bool) {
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
  }
  if explicit && dir_is_symlink {
    manager.attach_symlink_parent_watch(dir, true);
  }
}

fn arm_directory(dir: &InternedPath, disk: Option<&Arc<Mutex<DiskWatcher>>>) -> bool {
  match disk {
    Some(disk) => disk.lock().expect("lock disk watcher").arm_for_handoff(dir),
    None => os_dir_path(dir).is_dir(),
  }
}

pub(super) async fn resume_waiting_directories(
  manager: &Arc<WatcherManager>,
  analyzer: &RecommendedAnalyzer,
  root: &InternedPath,
  disk: Option<&Arc<Mutex<DiskWatcher>>>,
  acc: &mut RecoveryAccumulator,
) -> bool {
  let mut pending = vec![root.clone()];
  let mut resumed = false;
  while let Some(dir) = pending.pop() {
    if manager.is_closed() {
      break;
    }
    if !manager.is_waiting_for_parent(&dir)
      || manager.is_ignored_path(dir.as_ref()).await
      || !arm_directory(&dir, disk)
      || !manager.finish_parent_wait(&dir)
    {
      continue;
    }
    resumed = true;
    analyzer.invalidate_path(&dir);
    pending.extend(manager.waiting_children(&dir));
    let explicit = manager
      .directories
      .get(&dir)
      .is_some_and(|dw| dw.has_explicit_directory_sub());
    reattach_directory(manager, &dir, explicit);
    let Some((nested, subscribed)) = manager
      .directories
      .get(&dir)
      .map(|dw| (dw.nested_watching, dw.has_any_subscriber()))
    else {
      continue;
    };
    if !nested && !subscribed {
      continue;
    }
    let hook = disk.map(|disk| disk.as_ref() as &dyn DirWatchHook);
    let scanned = scan_directory_tree(manager, &[], std::slice::from_ref(&dir), hook).await;
    if nested {
      acc.record_scanned(manager, scanned);
    } else {
      acc.record_reappeared_entries(manager, scanned);
    }
    if explicit && &dir != root {
      let assoc = collect_present_associations(
        manager,
        &dir,
        &dir,
        PresentPathKind::from_is_dir(true),
        FsEventKind::Change,
        None,
      );
      acc.dependencies.extend(assoc.dependencies);
      for ev in assoc.raw {
        acc.recovered.push(ev.path, ev.kind);
      }
    }
  }
  resumed
}

pub(crate) async fn check_parent_subscription(
  manager: &Arc<WatcherManager>,
  analyzer: &RecommendedAnalyzer,
  child: &InternedPath,
  disk: Option<&Arc<Mutex<DiskWatcher>>>,
) -> Option<crate::ResolvedEvents> {
  let parent = DirectoryWatcher::owner(child)?;
  if !manager.is_waiting_for_parent(child) || manager.is_ignored_path(parent.as_ref()).await {
    return None;
  }
  let covered = match disk {
    Some(disk) => disk
      .lock()
      .expect("lock disk watcher")
      .ensure_parent_watch(&parent),
    None => os_dir_path(&parent).is_dir(),
  };
  if !covered {
    if !os_dir_path(&parent).is_dir() {
      manager.handle_directory_not_dir(&parent);
    }
    return None;
  }
  // An unreadable directory also waits in its parent. Only retry its scan
  // eagerly when it can be opened, otherwise wait for a real notification.
  if std::fs::read_dir(os_dir_path(child).as_ref()).is_err() {
    return None;
  }
  let mut acc = RecoveryAccumulator::default();
  if !resume_waiting_directories(manager, analyzer, child, disk, &mut acc).await {
    return None;
  }
  let mut direct = collect_present_associations(
    manager,
    child,
    child,
    PresentPathKind::from_is_dir(true),
    FsEventKind::Change,
    None,
  );
  direct.dependencies.extend(acc.dependencies);
  (!direct.dependencies.is_empty()).then(|| crate::ResolvedEvents {
    dependencies: direct.dependencies,
    raw: direct.raw,
    recovered: acc.recovered.into_vec(),
    context_removal: None,
  })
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
  let candidate_dirs: Vec<InternedPath> = manager
    .directories
    .iter()
    .filter(|entry| {
      let dw = entry.value();
      !dw.waiting_for_parent
        && dw.exists_on_disk
        && !dw.nested_watching
        && dw.has_any_subscriber()
        && (dw.path == *norm || dw.path.starts_with(norm))
    })
    .map(|entry| entry.key().clone())
    .collect();
  if !candidate_dirs.is_empty() {
    let scanned = scan_directory_tree(manager, &[], &candidate_dirs, None).await;
    acc.record_reappeared_entries(manager, scanned);
  }
  if !already_scanned_new_subdir {
    let nested_candidates: Vec<InternedPath> = manager
      .directories
      .iter()
      .filter(|entry| {
        let dw = entry.value();
        !dw.waiting_for_parent
          && dw.exists_on_disk
          && dw.nested_watching
          && (dw.path == *norm || dw.path.starts_with(norm))
      })
      .map(|entry| entry.key().clone())
      .collect();
    if !nested_candidates.is_empty() {
      let watch_hook = disk_watcher.map(|dw| dw.as_ref() as &dyn DirWatchHook);
      let scanned = scan_directory_tree(manager, &[], &nested_candidates, watch_hook).await;
      acc.record_scanned(manager, scanned);
    }
  }
}
