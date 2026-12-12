use rspack_paths::{InternedPath, InternedPathSet};

use crate::{
  EventBatch, FsEvent, FsEventKind,
  router::{DeliveryRole, ObservationScope, PresentObservation},
  scan::ScannedEvent,
  watcher_manager::{WatcherManager, normalize_dir_path, os_dir_path},
};

const SMALL_UNIQUE_LIMIT: usize = 16;

#[derive(Clone, Copy)]
pub(super) struct PresentPathKind {
  is_dir: bool,
  is_symlink: bool,
}

impl PresentPathKind {
  pub(super) const FILE: Self = Self {
    is_dir: false,
    is_symlink: false,
  };

  pub(super) fn new(is_dir: bool, is_symlink: bool) -> Self {
    Self { is_dir, is_symlink }
  }

  pub(super) fn from_is_dir(is_dir: bool) -> Self {
    Self {
      is_dir,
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
  scanned: Vec<ScannedEvent>,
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
  path_kind: PresentPathKind,
  kind: FsEventKind,
  watch_event_time: Option<u64>,
) -> PresentAssociations {
  let mut dependencies = UniqueEvents::default();
  let mut raw = UniqueEvents::default();
  let mut pushed_source_raw = false;
  let effective_dir = path_kind.is_dir || (path_kind.is_symlink && os_dir_path(path).is_dir());

  let obs = PresentObservation {
    target: path,
    norm,
    kind,
    effective_dir,
    is_symlink: path_kind.is_symlink,
    watch_event_time,
  };

  manager.router().deliver_present(&obs, |delivery| {
    let logical = delivery.logical.into_interned();
    match (delivery.role, delivery.scope) {
      (DeliveryRole::Directory, ObservationScope::Direct | ObservationScope::Bubbled) => {
        dependencies.push(logical, delivery.kind);
        if !pushed_source_raw {
          raw.push(path.clone(), kind);
          pushed_source_raw = true;
        }
      }
      (DeliveryRole::Entry | DeliveryRole::Missing, _) => {
        dependencies.push(logical.clone(), delivery.kind);
        raw.push(logical, delivery.kind);
      }
    }
  });

  PresentAssociations {
    dependencies: dependencies.into_vec(),
    raw: raw.into_vec(),
  }
}
