use rspack_paths::InternedPath;

use crate::{
  EventBatch, FsEvent, FsEventKind,
  directory_watcher::DirectoryWatcher,
  scan::ScannedEvent,
  watcher_manager::{WatcherManager, normalize_dir_path, os_dir_path},
};

/// Pure in-memory dependency lookup and `last_watch_event` bubbling for a
/// path confirmed to exist on disk (`lstat` succeeded). ZERO syscalls!
pub(super) fn collect_present_associations(
  manager: &WatcherManager,
  path: &InternedPath,
  norm: &InternedPath,
  is_dir: bool,
  is_symlink: bool,
  kind: FsEventKind,
  watch_event_time: Option<u64>,
) -> Vec<(InternedPath, FsEventKind)> {
  let mut associated = Vec::new();
  let effective_dir = is_dir || (is_symlink && os_dir_path(path).is_dir());

  if effective_dir && let Some(mut dw) = manager.directories.get_mut(norm) {
    if let Some(ts) = watch_event_time {
      dw.last_watch_event = dw.last_watch_event.max(ts);
    }
    if dw.has_explicit_directory_sub() {
      for logical in dw.logical_directories() {
        associated.push((logical, kind));
      }
    }
  }

  if let Some(owner_dir) = DirectoryWatcher::owner(path)
    && let Some(dw) = manager.directories.get(&owner_dir)
  {
    let include_direct = if effective_dir && !is_symlink {
      dw.has_missing_sub(path)
    } else {
      dw.has_file_or_missing_sub(path)
    };
    if include_direct && !associated.iter().any(|(existing, _)| existing == path) {
      associated.push((path.clone(), kind));
    }
  }

  for ancestor_path in path.ancestors().skip(1) {
    let ancestor = normalize_dir_path(&InternedPath::from(ancestor_path));
    collect_ancestor_association(
      manager,
      &ancestor,
      FsEventKind::Change,
      watch_event_time,
      &mut associated,
    );
  }

  associated
}

pub(super) fn collect_ancestor_association(
  manager: &WatcherManager,
  ancestor: &InternedPath,
  kind: FsEventKind,
  now: Option<u64>,
  associated: &mut Vec<(InternedPath, FsEventKind)>,
) {
  if let Some(mut dw) = manager.directories.get_mut(ancestor) {
    if let Some(now) = now
      && dw.is_active_directory()
    {
      dw.last_watch_event = dw.last_watch_event.max(now);
    }
    if dw.has_explicit_directory_sub() {
      for logical in dw.logical_directories() {
        associated.push((logical, kind));
      }
    }
  }
  if let Some(ancestor_owner) = DirectoryWatcher::owner(ancestor)
    && let Some(parent_dw) = manager.directories.get(&ancestor_owner)
    && parent_dw.has_missing_sub(ancestor)
    && !associated.iter().any(|(existing, _)| existing == ancestor)
  {
    associated.push((ancestor.clone(), kind));
  }
}

pub(super) fn collect_scanned_discoveries(
  manager: &WatcherManager,
  scanned: Vec<ScannedEvent>,
  recovered: &mut EventBatch,
  extra_associated: &mut Vec<(InternedPath, FsEventKind)>,
) {
  for ev in scanned {
    let norm = normalize_dir_path(&ev.path);
    let is_dir = manager.directories.contains_key(&norm);
    let assoc =
      collect_present_associations(manager, &ev.path, &norm, is_dir, false, ev.kind, None);
    if !assoc.is_empty() {
      recovered.push(FsEvent {
        path: ev.path,
        kind: ev.kind,
      });
      extra_associated.extend(assoc);
    }
  }
}
