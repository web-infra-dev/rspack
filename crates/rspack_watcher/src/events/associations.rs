use rspack_paths::{InternedPath, InternedPathSet};

use crate::{
  EventBatch, FsEvent, FsEventKind,
  graph::DirGraph,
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
  let mut graph = manager.lock_graph();
  for ev in scanned {
    let norm = normalize_dir_path(&ev.path);
    let is_dir = graph.contains_dir(&norm);
    let assoc = collect_present_associations_in_graph(
      &mut graph,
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

pub(super) fn collect_present_associations(
  manager: &WatcherManager,
  path: &InternedPath,
  norm: &InternedPath,
  path_kind: PresentPathKind,
  kind: FsEventKind,
  watch_event_time: Option<u64>,
) -> PresentAssociations {
  let mut graph = manager.lock_graph();
  collect_present_associations_in_graph(&mut graph, path, norm, path_kind, kind, watch_event_time)
}

/// Pure in-memory dependency lookup and `last_watch_event` bubbling for a
/// path confirmed to exist on disk (`lstat` succeeded). ZERO syscalls!
pub(super) fn collect_present_associations_in_graph(
  graph: &mut DirGraph,
  path: &InternedPath,
  norm: &InternedPath,
  path_kind: PresentPathKind,
  kind: FsEventKind,
  watch_event_time: Option<u64>,
) -> PresentAssociations {
  let mut dependencies = UniqueEvents::default();
  let mut raw = UniqueEvents::default();
  let effective_dir = path_kind.effective_dir;

  if effective_dir && let Some(dir_id) = graph.get_dir_id(norm) {
    let DirGraph { dirs, subs, .. } = graph;
    let dw = &mut dirs[dir_id];
    if let Some(ts) = watch_event_time {
      dw.mark_watch_event(ts);
    }
    if dw.has_explicit_directory_sub(subs) {
      for logical in dw.logical_directories(subs) {
        dependencies.push(FsEvent::new(logical.into_interned(), kind));
      }
      raw.push(FsEvent::new(path.clone(), kind));
    }
  }

  if let Some(owner_dir) = owner_path(path)
    && let Some(dw) = graph.get_dir(&owner_dir)
  {
    let include_file = !(effective_dir && !path_kind.is_symlink);
    for logical in dw.file_or_missing_logical_paths(&graph.subs, path, include_file, true) {
      let event = FsEvent::new(logical.into_interned(), kind);
      dependencies.push(event.clone());
      raw.push(event);
    }
  }

  for ancestor_path in path.ancestors().skip(1) {
    let ancestor = normalize_dir_path(&InternedPath::from(ancestor_path));
    if record_ancestor_dir_subs(
      graph,
      &ancestor,
      FsEventKind::Change,
      watch_event_time,
      &mut dependencies,
    ) {
      raw.push(FsEvent::new(path.clone(), kind));
    }
    record_ancestor_missing_subs(
      graph,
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
  graph: &mut DirGraph,
  ancestor: &InternedPath,
  watch_event_time: Option<u64>,
  dependencies: &mut UniqueEvents,
) {
  record_ancestor_dir_subs(
    graph,
    ancestor,
    FsEventKind::Change,
    watch_event_time,
    dependencies,
  );
  record_ancestor_missing_subs(
    graph,
    ancestor,
    FsEventKind::Change,
    dependencies,
    None,
    None,
  );
}

pub(super) fn record_ancestor_removal(
  graph: &mut DirGraph,
  ancestor: &InternedPath,
  dependencies: &mut UniqueEvents,
  missing_deps: &mut InternedPathSet,
) {
  record_ancestor_dir_subs(graph, ancestor, FsEventKind::Remove, None, dependencies);
  record_ancestor_missing_subs(
    graph,
    ancestor,
    FsEventKind::Remove,
    dependencies,
    None,
    Some(missing_deps),
  );
}

fn record_ancestor_dir_subs(
  graph: &mut DirGraph,
  ancestor: &InternedPath,
  kind: FsEventKind,
  watch_event_time: Option<u64>,
  dependencies: &mut UniqueEvents,
) -> bool {
  let Some(dir_id) = graph.get_dir_id(ancestor) else {
    return false;
  };
  let DirGraph { dirs, subs, .. } = graph;
  let dw = &mut dirs[dir_id];
  if let Some(now) = watch_event_time
    && dw.is_active_directory(subs)
  {
    dw.mark_watch_event(now);
  }
  let has_explicit = dw.has_explicit_directory_sub(subs);
  let has_missing_dir = dw.has_missing_dir_sub(subs);
  if !has_explicit && !has_missing_dir {
    return false;
  }
  for logical in dw.logical_directories(subs) {
    dependencies.push(FsEvent::new(logical.into_interned(), kind));
  }
  for logical in dw.missing_dir_logicals(subs) {
    dependencies.push(FsEvent::new(logical.into_interned(), kind));
  }
  true
}

fn record_ancestor_missing_subs(
  graph: &DirGraph,
  ancestor: &InternedPath,
  kind: FsEventKind,
  dependencies: &mut UniqueEvents,
  mut raw: Option<&mut UniqueEvents>,
  mut missing_deps: Option<&mut InternedPathSet>,
) {
  let Some(ancestor_owner) = owner_path(ancestor) else {
    return;
  };
  let Some(parent_dw) = graph.get_dir(&ancestor_owner) else {
    return;
  };
  for logical in parent_dw.file_or_missing_logical_paths(&graph.subs, ancestor, false, true) {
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
