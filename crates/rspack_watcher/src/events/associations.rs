use rspack_paths::{InternedPath, InternedPathSet};

use crate::{
  EventBatch, FsEvent, FsEventKind,
  directory_watcher::DirectoryWatcher,
  scan::ScannedEvent,
  watcher_manager::{WatcherManager, normalize_dir_path, os_dir_path},
};

pub(super) struct PresentAssociations {
  pub(super) dependencies: Vec<(InternedPath, FsEventKind)>,
  pub(super) raw: EventBatch,
}

pub(super) fn push_unique_event(
  events: &mut Vec<(InternedPath, FsEventKind)>,
  path: InternedPath,
  kind: FsEventKind,
) {
  if !events.iter().any(|(existing, _)| existing == &path) {
    events.push((path, kind));
  }
}

pub(super) fn push_unique_raw(raw: &mut EventBatch, path: InternedPath, kind: FsEventKind) {
  if !raw.iter().any(|existing| existing.path == path) {
    raw.push(FsEvent { path, kind });
  }
}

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
) -> PresentAssociations {
  let mut dependencies = Vec::new();
  let mut raw = Vec::new();
  let effective_dir = is_dir || (is_symlink && os_dir_path(path).is_dir());

  if effective_dir && let Some(mut dw) = manager.directories.get_mut(norm) {
    if let Some(ts) = watch_event_time {
      dw.last_watch_event = dw.last_watch_event.max(ts);
    }
    if dw.has_explicit_directory_sub() {
      for logical in dw.logical_directories() {
        push_unique_event(&mut dependencies, logical, kind);
      }
      push_unique_raw(&mut raw, path.clone(), kind);
    }
  }

  if let Some(owner_dir) = DirectoryWatcher::owner(path)
    && let Some(dw) = manager.directories.get(&owner_dir)
  {
    let include_file = !(effective_dir && !is_symlink);
    for logical in dw.file_or_missing_logical_paths(path, include_file, true) {
      push_unique_event(&mut dependencies, logical.clone(), kind);
      push_unique_raw(&mut raw, logical, kind);
    }
  }

  for ancestor_path in path.ancestors().skip(1) {
    let ancestor = normalize_dir_path(&InternedPath::from(ancestor_path));
    collect_ancestor_association(
      manager,
      &ancestor,
      path,
      FsEventKind::Change,
      watch_event_time,
      &mut dependencies,
      Some(&mut raw),
      None,
    );
  }

  PresentAssociations { dependencies, raw }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn collect_ancestor_association(
  manager: &WatcherManager,
  ancestor: &InternedPath,
  source_path: &InternedPath,
  kind: FsEventKind,
  now: Option<u64>,
  dependencies: &mut Vec<(InternedPath, FsEventKind)>,
  mut raw: Option<&mut EventBatch>,
  mut missing_deps: Option<&mut InternedPathSet>,
) {
  if let Some(mut dw) = manager.directories.get_mut(ancestor) {
    if let Some(now) = now
      && dw.is_active_directory()
    {
      dw.last_watch_event = dw.last_watch_event.max(now);
    }
    if dw.has_explicit_directory_sub() {
      for logical in dw.logical_directories() {
        push_unique_event(dependencies, logical, kind);
      }
      if kind == FsEventKind::Change
        && let Some(raw) = raw.as_deref_mut()
      {
        push_unique_raw(raw, source_path.clone(), kind);
      }
    }
  }
  if let Some(ancestor_owner) = DirectoryWatcher::owner(ancestor)
    && let Some(parent_dw) = manager.directories.get(&ancestor_owner)
  {
    for logical in parent_dw.file_or_missing_logical_paths(ancestor, false, true) {
      if let Some(deps) = missing_deps.as_deref_mut() {
        deps.insert(logical.clone());
      }
      push_unique_event(dependencies, logical.clone(), kind);
      if let Some(raw) = raw.as_deref_mut() {
        push_unique_raw(raw, logical, kind);
      }
    }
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
    if !assoc.dependencies.is_empty() {
      for raw_ev in assoc.raw {
        push_unique_raw(recovered, raw_ev.path, raw_ev.kind);
      }
      extra_associated.extend(assoc.dependencies);
    }
  }
}
