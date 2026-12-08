use rspack_paths::{InternedPath, InternedPathSet};

use crate::{
  EventBatch, FsEvent, FsEventKind,
  directory_watcher::DirectoryWatcher,
  scan::ScannedEvent,
  watcher_manager::{WatcherManager, normalize_dir_path, os_dir_path},
};

const SMALL_UNIQUE_LIMIT: usize = 16;

pub(super) struct PresentAssociations {
  pub(super) dependencies: Vec<(InternedPath, FsEventKind)>,
  pub(super) raw: EventBatch,
}

#[derive(Default)]
pub(super) struct UniqueEvents {
  items: Vec<(InternedPath, FsEventKind)>,
  seen: Option<InternedPathSet>,
}

impl UniqueEvents {
  pub(super) fn push(&mut self, path: InternedPath, kind: FsEventKind) {
    if let Some(seen) = &mut self.seen {
      if seen.insert(path.clone()) {
        self.items.push((path, kind));
      }
      return;
    }
    if self.items.iter().any(|(existing, _)| existing == &path) {
      return;
    }
    if self.items.len() >= SMALL_UNIQUE_LIMIT {
      let mut seen: InternedPathSet = self.items.iter().map(|(p, _)| p.clone()).collect();
      seen.insert(path.clone());
      self.seen = Some(seen);
    }
    self.items.push((path, kind));
  }

  pub(super) fn retain_mut(&mut self, mut f: impl FnMut(&mut (InternedPath, FsEventKind)) -> bool) {
    self.items.retain_mut(|item| f(item));
    self.seen = None;
  }

  pub(super) fn any(&self, f: impl FnMut(&(InternedPath, FsEventKind)) -> bool) -> bool {
    self.items.iter().any(f)
  }

  pub(super) fn is_empty(&self) -> bool {
    self.items.is_empty()
  }

  pub(super) fn iter(&self) -> std::slice::Iter<'_, (InternedPath, FsEventKind)> {
    self.items.iter()
  }

  pub(super) fn into_vec(self) -> Vec<(InternedPath, FsEventKind)> {
    self.items
  }
}

#[derive(Default)]
pub(super) struct UniqueRaw {
  items: EventBatch,
  seen: Option<InternedPathSet>,
}

impl UniqueRaw {
  pub(super) fn push(&mut self, path: InternedPath, kind: FsEventKind) {
    if let Some(seen) = &mut self.seen {
      if seen.insert(path.clone()) {
        self.items.push(FsEvent { path, kind });
      }
      return;
    }
    if self.items.iter().any(|existing| existing.path == path) {
      return;
    }
    if self.items.len() >= SMALL_UNIQUE_LIMIT {
      let mut seen: InternedPathSet = self.items.iter().map(|ev| ev.path.clone()).collect();
      seen.insert(path.clone());
      self.seen = Some(seen);
    }
    self.items.push(FsEvent { path, kind });
  }

  pub(super) fn is_empty(&self) -> bool {
    self.items.is_empty()
  }

  pub(super) fn retain(&mut self, mut f: impl FnMut(&FsEvent) -> bool) {
    self.items.retain(|ev| f(ev));
    self.seen = None;
  }

  pub(super) fn into_vec(self) -> EventBatch {
    self.items
  }
}

pub(super) fn collect_scanned_discoveries(
  manager: &WatcherManager,
  scanned: Vec<ScannedEvent>,
  recovered: &mut UniqueRaw,
  extra_associated: &mut Vec<(InternedPath, FsEventKind)>,
) {
  for ev in scanned {
    let norm = normalize_dir_path(&ev.path);
    let is_dir = manager.directories.contains_key(&norm);
    let assoc =
      collect_present_associations(manager, &ev.path, &norm, is_dir, false, ev.kind, None);
    if !assoc.dependencies.is_empty() {
      for raw_ev in assoc.raw {
        recovered.push(raw_ev.path, raw_ev.kind);
      }
      extra_associated.extend(assoc.dependencies);
    }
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
  let mut dependencies = UniqueEvents::default();
  let mut raw = UniqueRaw::default();
  let effective_dir = is_dir || (is_symlink && os_dir_path(path).is_dir());

  if effective_dir && let Some(mut dw) = manager.directories.get_mut(norm) {
    if let Some(ts) = watch_event_time {
      dw.last_watch_event = dw.last_watch_event.max(ts);
    }
    if dw.has_explicit_directory_sub() {
      for logical in dw.logical_directories() {
        dependencies.push(logical, kind);
      }
      raw.push(path.clone(), kind);
    }
  }

  if let Some(owner_dir) = DirectoryWatcher::owner(path)
    && let Some(dw) = manager.directories.get(&owner_dir)
  {
    let include_file = !(effective_dir && !is_symlink);
    for logical in dw.file_or_missing_logical_paths(path, include_file, true) {
      dependencies.push(logical.clone(), kind);
      raw.push(logical, kind);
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

  PresentAssociations {
    dependencies: dependencies.into_vec(),
    raw: raw.into_vec(),
  }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn collect_ancestor_association(
  manager: &WatcherManager,
  ancestor: &InternedPath,
  source_path: &InternedPath,
  kind: FsEventKind,
  now: Option<u64>,
  dependencies: &mut UniqueEvents,
  mut raw: Option<&mut UniqueRaw>,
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
        dependencies.push(logical, kind);
      }
      if kind == FsEventKind::Change
        && let Some(raw) = raw.as_deref_mut()
      {
        raw.push(source_path.clone(), kind);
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
      dependencies.push(logical.clone(), kind);
      if let Some(raw) = raw.as_deref_mut() {
        raw.push(logical, kind);
      }
    }
  }
}
