use rspack_paths::{InternedPath, InternedPathSet};

use crate::{
  EventBatch, FsEvent, FsEventKind,
  directory_watcher::DirectoryWatcher,
  watcher_manager::{WatcherManager, normalize_dir_path, os_dir_path},
};

const SMALL_UNIQUE_LIMIT: usize = 16;

#[derive(Clone, Copy)]
pub(super) struct PresentPathKind {
  is_dir: bool,
  is_symlink: bool,
  appeared: bool,
}

impl PresentPathKind {
  pub(super) const FILE: Self = Self {
    is_dir: false,
    is_symlink: false,
    appeared: false,
  };

  pub(super) fn new(is_dir: bool, is_symlink: bool, appeared: bool) -> Self {
    Self {
      is_dir,
      is_symlink,
      appeared,
    }
  }

  pub(super) fn from_is_dir(is_dir: bool) -> Self {
    Self {
      is_dir,
      ..Self::FILE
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
  let live_follow = manager.follow_symlinks && watch_event_time.is_some();
  let effective_dir = path_kind.is_dir || (path_kind.is_symlink && os_dir_path(path).is_dir());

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

  if let Some(owner_dir) = DirectoryWatcher::owner(path)
    && let Some(dw) = manager.directories.get(&owner_dir)
  {
    // A former hop can be replaced with a real directory.
    let include_file = !path_kind.is_dir || (live_follow && path_kind.appeared);
    for logical in dw
      .entry_subscribers()
      .file_or_missing_logical_paths(path, include_file, true)
    {
      let event = FsEvent::new(logical.into_interned(), kind);
      dependencies.push(event.clone());
      raw.push(event);
    }
  }

  // A newly linked ancestor was not a hop in the previous resolution.
  if live_follow && path_kind.is_symlink {
    let descendants = manager.collect_descendant_dws(norm);
    for dir in std::iter::once(norm).chain(&descendants) {
      if let Some(dw) = manager.directories.get(dir) {
        for logical in dw
          .logical_directories()
          .into_iter()
          .chain(dw.entry_subscribers().logical_paths())
        {
          let event = FsEvent::new(logical.into_interned(), kind);
          dependencies.push(event.clone());
          raw.push(event);
        }
      }
    }
  }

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
  }

  PresentAssociations {
    dependencies: dependencies.into_vec(),
    raw: raw.into_vec(),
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
  let Some(ancestor_owner) = DirectoryWatcher::owner(ancestor) else {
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
