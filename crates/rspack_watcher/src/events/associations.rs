use std::collections::VecDeque;

use rspack_paths::{InternedPath, InternedPathSet};

use crate::{
  EventBatch, FsEvent, FsEventKind,
  paths::{normalize_dir_path, owner_path},
  watcher_manager::WatcherManager,
};

const SMALL_UNIQUE_LIMIT: usize = 16;

#[derive(Clone, Copy)]
pub(super) struct PresentPathKind {
  effective_dir: bool,
  is_symlink: bool,
}

impl PresentPathKind {
  pub(super) const FILE: Self = Self {
    effective_dir: false,
    is_symlink: false,
  };

  pub(super) fn new(effective_dir: bool, is_symlink: bool) -> Self {
    Self {
      effective_dir,
      is_symlink,
    }
  }

  pub(super) fn from_is_dir(is_dir: bool) -> Self {
    Self {
      effective_dir: is_dir,
      is_symlink: false,
    }
  }
}

pub(super) struct PresentAssociations {
  pub(super) dependencies: EventBatch,
  pub(super) raw: EventBatch,
}

#[derive(Default)]
pub(super) struct UniqueEvents {
  items: EventBatch,
  seen: Option<InternedPathSet>,
}

impl UniqueEvents {
  #[inline(never)]
  pub(super) fn push(&mut self, event: FsEvent) {
    if let Some(seen) = &mut self.seen {
      if seen.insert(event.path.clone()) {
        self.items.push(event);
      }
      return;
    }
    if self
      .items
      .iter()
      .any(|existing| existing.path == event.path)
    {
      return;
    }
    if self.items.len() >= SMALL_UNIQUE_LIMIT {
      let mut seen: InternedPathSet = self.items.iter().map(|ev| ev.path.clone()).collect();
      seen.insert(event.path.clone());
      self.seen = Some(seen);
    }
    self.items.push(event);
  }

  pub(super) fn extend(&mut self, events: EventBatch) {
    for event in events {
      self.push(event);
    }
  }

  pub(super) fn is_empty(&self) -> bool {
    self.items.is_empty()
  }

  pub(super) fn retain(&mut self, mut f: impl FnMut(&FsEvent) -> bool) {
    self.items.retain(|ev| f(ev));
    self.seen = None;
  }

  pub(super) fn retain_mut(&mut self, mut f: impl FnMut(&mut FsEvent) -> bool) {
    self.items.retain_mut(|ev| f(ev));
    self.seen = None;
  }

  pub(super) fn any(&self, f: impl FnMut(&FsEvent) -> bool) -> bool {
    self.items.iter().any(f)
  }

  pub(super) fn iter(&self) -> std::slice::Iter<'_, FsEvent> {
    self.items.iter()
  }

  pub(super) fn into_vec(self) -> EventBatch {
    self.items
  }
}

pub(super) fn collect_scanned_discoveries(
  manager: &WatcherManager,
  scanned: EventBatch,
  recovered: &mut UniqueEvents,
  extra_associated: &mut EventBatch,
) {
  for ev in scanned {
    let norm = normalize_dir_path(&ev.path);
    let is_dir = manager.directories.contains_key(&norm);
    let assoc = collect_present_associations(
      manager,
      &ev.path,
      &norm,
      PresentPathKind::from_is_dir(is_dir),
      ev.kind,
      None,
    );
    if !assoc.dependencies.is_empty() {
      recovered.extend(assoc.raw);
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
  path_kind: PresentPathKind,
  kind: FsEventKind,
  watch_event_time: Option<u64>,
) -> PresentAssociations {
  let mut dependencies = UniqueEvents::default();
  let mut raw = UniqueEvents::default();
  let effective_dir = path_kind.effective_dir;

  if effective_dir && let Some(mut dw) = manager.directories.get_mut(norm) {
    if let Some(ts) = watch_event_time {
      dw.mark_watch_event(ts);
    }
    if dw.has_explicit_directory_sub() {
      for logical in dw.logical_directories() {
        dependencies.push(FsEvent::new(logical.into_interned(), kind));
      }
      raw.push(FsEvent::new(path.clone(), kind));
    }
  }

  if let Some(owner_dir) = owner_path(path)
    && let Some(dw) = manager.directories.get(&owner_dir)
  {
    let include_file = !(effective_dir && !path_kind.is_symlink);
    for logical in dw
      .entry_subscribers()
      .file_or_missing_logical_paths(path, include_file, true)
    {
      let event = FsEvent::new(logical.into_interned(), kind);
      dependencies.push(event.clone());
      raw.push(event);
    }
  }

  let mut has_symlink_ancestors = false;
  let mut symlink_queue = VecDeque::new();
  for ancestor_path in path.ancestors().skip(1) {
    let ancestor = normalize_dir_path(&InternedPath::from(ancestor_path));
    if record_ancestor_dir_subs(
      manager,
      &ancestor,
      FsEventKind::Change,
      watch_event_time,
      &mut dependencies,
    ) {
      raw.push(FsEvent::new(path.clone(), kind));
    }
    record_ancestor_missing_subs(
      manager,
      &ancestor,
      FsEventKind::Change,
      &mut dependencies,
      Some(&mut raw),
      None,
    );
    if manager.has_dir_symlinks()
      && let Some(dw) = manager.directories.get(&ancestor)
      && !dw.symlink_parents.is_empty()
    {
      has_symlink_ancestors = true;
      symlink_queue.extend(dw.symlink_parents.iter().cloned());
    }
  }

  if has_symlink_ancestors {
    let mut visited: InternedPathSet = path
      .ancestors()
      .skip(1)
      .map(|ancestor_path| normalize_dir_path(&InternedPath::from(ancestor_path)))
      .collect();
    bubble_symlink_parents(
      manager,
      path,
      kind,
      watch_event_time,
      &mut symlink_queue,
      &mut visited,
      &mut dependencies,
      Some(&mut raw),
    );
  }

  PresentAssociations {
    dependencies: dependencies.into_vec(),
    raw: raw.into_vec(),
  }
}

#[allow(clippy::too_many_arguments)]
fn bubble_symlink_parents(
  manager: &WatcherManager,
  path: &InternedPath,
  kind: FsEventKind,
  watch_event_time: Option<u64>,
  queue: &mut VecDeque<InternedPath>,
  visited: &mut InternedPathSet,
  dependencies: &mut UniqueEvents,
  mut raw: Option<&mut UniqueEvents>,
) {
  while let Some(sp) = queue.pop_front() {
    for ancestor_path in sp.ancestors() {
      let ancestor = normalize_dir_path(&InternedPath::from(ancestor_path));
      if !visited.insert(ancestor.clone()) {
        continue;
      }
      if record_ancestor_dir_subs(
        manager,
        &ancestor,
        FsEventKind::Change,
        watch_event_time,
        dependencies,
      ) && let Some(raw_events) = raw.as_deref_mut()
      {
        raw_events.push(FsEvent::new(path.clone(), kind));
      }
      record_ancestor_missing_subs(
        manager,
        &ancestor,
        FsEventKind::Change,
        dependencies,
        raw.as_deref_mut(),
        None,
      );
      if let Some(dw) = manager.directories.get(&ancestor)
        && !dw.symlink_parents.is_empty()
      {
        for next_sp in &dw.symlink_parents {
          if !visited.contains(next_sp) {
            queue.push_back(next_sp.clone());
          }
        }
      }
    }
  }
}

pub(super) fn record_ancestor_change(
  manager: &WatcherManager,
  ancestor: &InternedPath,
  watch_event_time: Option<u64>,
  dependencies: &mut UniqueEvents,
) {
  record_ancestor_dir_subs(
    manager,
    ancestor,
    FsEventKind::Change,
    watch_event_time,
    dependencies,
  );
  record_ancestor_missing_subs(
    manager,
    ancestor,
    FsEventKind::Change,
    dependencies,
    None,
    None,
  );
  if manager.has_dir_symlinks()
    && let Some(dw) = manager.directories.get(ancestor)
    && !dw.symlink_parents.is_empty()
  {
    let mut queue: VecDeque<InternedPath> = dw.symlink_parents.iter().cloned().collect();
    drop(dw);
    let mut visited = InternedPathSet::default();
    visited.insert(ancestor.clone());
    bubble_symlink_parents(
      manager,
      ancestor,
      FsEventKind::Change,
      watch_event_time,
      &mut queue,
      &mut visited,
      dependencies,
      None,
    );
  }
}

pub(super) fn record_ancestor_removal(
  manager: &WatcherManager,
  ancestor: &InternedPath,
  dependencies: &mut UniqueEvents,
  missing_deps: &mut InternedPathSet,
) {
  record_ancestor_dir_subs(manager, ancestor, FsEventKind::Remove, None, dependencies);
  record_ancestor_missing_subs(
    manager,
    ancestor,
    FsEventKind::Remove,
    dependencies,
    None,
    Some(missing_deps),
  );
}

fn record_ancestor_dir_subs(
  manager: &WatcherManager,
  ancestor: &InternedPath,
  kind: FsEventKind,
  watch_event_time: Option<u64>,
  dependencies: &mut UniqueEvents,
) -> bool {
  let Some(mut dw) = manager.directories.get_mut(ancestor) else {
    return false;
  };
  if let Some(now) = watch_event_time
    && dw.is_active_directory()
  {
    dw.mark_watch_event(now);
  }
  if !dw.has_explicit_directory_sub() {
    return false;
  }
  for logical in dw.logical_directories() {
    dependencies.push(FsEvent::new(logical.into_interned(), kind));
  }
  true
}

fn record_ancestor_missing_subs(
  manager: &WatcherManager,
  ancestor: &InternedPath,
  kind: FsEventKind,
  dependencies: &mut UniqueEvents,
  mut raw: Option<&mut UniqueEvents>,
  mut missing_deps: Option<&mut InternedPathSet>,
) {
  let Some(ancestor_owner) = owner_path(ancestor) else {
    return;
  };
  let Some(parent_dw) = manager.directories.get(&ancestor_owner) else {
    return;
  };
  for logical in parent_dw
    .entry_subscribers()
    .file_or_missing_logical_paths(ancestor, false, true)
  {
    let logical = logical.into_interned();
    if let Some(deps) = missing_deps.as_deref_mut() {
      deps.insert(logical.clone());
    }
    let event = FsEvent::new(logical, kind);
    if let Some(raw) = raw.as_deref_mut() {
      raw.push(event.clone());
    }
    dependencies.push(event);
  }
}
