use std::{borrow::Borrow, collections::hash_map::Entry, ffi::OsStr, sync::Arc};

use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};

use crate::paths::{LogicalPath, LogicalPathMap, TargetPath, TargetPathMap, TargetRef};

/// Subscription kind for a direct child entry inside a `DirectoryWatcher`.
/// Explicit directory subscriptions live in [`DirectorySubscribers`] instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WatcherSubKind {
  File,
  Missing,
  DirectoryHop,
}

impl WatcherSubKind {
  pub(crate) fn is_file_level(self) -> bool {
    matches!(self, Self::File | Self::DirectoryHop)
  }
}

/// Explicit directory subscribers for a `DirectoryWatcher`'s own path (`self.path`).
/// Inline for 0 or 1 logical directory path (zero heap allocation in the common case).
#[derive(Default)]
pub(crate) enum DirectorySubscribers {
  #[default]
  Empty,
  Single {
    logical_path: LogicalPath,
    start_time: u64,
  },
  Many(Box<LogicalPathMap<u64>>),
}

impl DirectorySubscribers {
  pub(crate) fn is_empty(&self) -> bool {
    matches!(self, Self::Empty)
  }

  pub(crate) fn add(&mut self, logical_path: &LogicalPath, start_time: u64) {
    match self {
      Self::Empty => {
        *self = Self::Single {
          logical_path: logical_path.clone(),
          start_time,
        };
      }
      Self::Single {
        logical_path: existing,
        start_time: existing_start,
      } => {
        if existing == logical_path {
          *existing_start = start_time;
          return;
        }
        let mut map = LogicalPathMap::default();
        map.insert(existing.clone(), *existing_start);
        map.insert(logical_path.clone(), start_time);
        *self = Self::Many(Box::new(map));
      }
      Self::Many(map) => {
        map.insert(logical_path.clone(), start_time);
      }
    }
  }

  pub(crate) fn remove(&mut self, logical_path: &LogicalPath) {
    match self {
      Self::Empty => {}
      Self::Single {
        logical_path: existing,
        ..
      } => {
        if existing == logical_path {
          *self = Self::Empty;
        }
      }
      Self::Many(map) => {
        map.remove(logical_path);
        if map.is_empty() {
          *self = Self::Empty;
        }
      }
    }
  }

  pub(crate) fn logical_paths(&self) -> Vec<LogicalPath> {
    match self {
      Self::Empty => Vec::new(),
      Self::Single { logical_path, .. } => vec![logical_path.clone()],
      Self::Many(map) => map.keys().cloned().collect(),
    }
  }

  pub(crate) fn min_start_time(&self) -> Option<u64> {
    match self {
      Self::Empty => None,
      Self::Single { start_time, .. } => Some(*start_time),
      Self::Many(map) => map.values().copied().min(),
    }
  }

  pub(crate) fn has_unmasked(
    &self,
    finished_at: u64,
    parent_missing_logicals: &InternedPathSet,
  ) -> bool {
    match self {
      Self::Empty => false,
      Self::Single {
        logical_path,
        start_time,
      } => {
        *start_time <= finished_at
          && !parent_missing_logicals.contains(&logical_path.normalized_dir())
      }
      Self::Many(map) => map.iter().any(|(logical, &start_time)| {
        start_time <= finished_at && !parent_missing_logicals.contains(&logical.normalized_dir())
      }),
    }
  }
}

const MASK_FILE: u8 = 1;
const MASK_MISSING: u8 = 2;
const MASK_DIR_HOP: u8 = 4;
const MASK_FILE_LEVEL: u8 = MASK_FILE | MASK_DIR_HOP;

#[derive(Debug, Clone, PartialEq, Eq)]
struct EntrySubscription {
  kind: WatcherSubKind,
  logical_path: LogicalPath,
  start_time: u64,
}

#[derive(Clone, Copy, Default)]
struct EntrySubTimes {
  mask: u8,
  file: u64,
  missing: u64,
  dir_hop: u64,
}

impl EntrySubTimes {
  fn bit(kind: WatcherSubKind) -> u8 {
    match kind {
      WatcherSubKind::File => MASK_FILE,
      WatcherSubKind::Missing => MASK_MISSING,
      WatcherSubKind::DirectoryHop => MASK_DIR_HOP,
    }
  }

  fn set(&mut self, kind: WatcherSubKind, start_time: u64) -> bool {
    let bit = Self::bit(kind);
    let added = (self.mask & bit) == 0;
    self.mask |= bit;
    match kind {
      WatcherSubKind::File => self.file = start_time,
      WatcherSubKind::Missing => self.missing = start_time,
      WatcherSubKind::DirectoryHop => self.dir_hop = start_time,
    }
    added
  }

  fn clear(&mut self, kind: WatcherSubKind) -> bool {
    let bit = Self::bit(kind);
    let removed = (self.mask & bit) != 0;
    self.mask &= !bit;
    removed
  }

  fn is_empty(&self) -> bool {
    self.mask == 0
  }
}

struct EntrySubMap {
  entries: LogicalPathMap<EntrySubTimes>,
  file_count: usize,
  missing_count: usize,
  dir_hop_count: usize,
}

impl EntrySubMap {
  fn adjust_count(&mut self, kind: WatcherSubKind, delta: isize) {
    let slot = match kind {
      WatcherSubKind::File => &mut self.file_count,
      WatcherSubKind::Missing => &mut self.missing_count,
      WatcherSubKind::DirectoryHop => &mut self.dir_hop_count,
    };
    *slot = slot.saturating_add_signed(delta);
  }

  fn active_mask(&self, want: u8) -> u8 {
    let mut active = 0u8;
    if (want & MASK_FILE) != 0 && self.file_count > 0 {
      active |= MASK_FILE;
    }
    if (want & MASK_MISSING) != 0 && self.missing_count > 0 {
      active |= MASK_MISSING;
    }
    if (want & MASK_DIR_HOP) != 0 && self.dir_hop_count > 0 {
      active |= MASK_DIR_HOP;
    }
    active
  }

  fn insert(&mut self, kind: WatcherSubKind, logical_path: LogicalPath, start_time: u64) {
    let slot = self.entries.entry(logical_path).or_default();
    if slot.set(kind, start_time) {
      self.adjust_count(kind, 1);
    }
  }

  fn remove(&mut self, kind: WatcherSubKind, logical_path: &LogicalPath) -> bool {
    if let Some(slot) = self.entries.get_mut(logical_path) {
      let cleared = slot.clear(kind);
      let empty = slot.is_empty();
      if empty {
        self.entries.remove(logical_path);
      }
      if cleared {
        self.adjust_count(kind, -1);
      }
    }
    self.entries.is_empty()
  }
}

enum EntrySubscribersInner {
  Single(EntrySubscription),
  Many(Box<EntrySubMap>),
}

/// Per-child-entry reverse subscriber index optimized for both single-subscriber
/// paths (inline, zero extra heap allocation) and shared symlink hops (O(1) insert/remove).
pub(crate) struct EntrySubscribers(EntrySubscribersInner);

impl EntrySubscribers {
  fn single(kind: WatcherSubKind, logical_path: LogicalPath, start_time: u64) -> Self {
    Self(EntrySubscribersInner::Single(EntrySubscription {
      kind,
      logical_path,
      start_time,
    }))
  }

  #[inline(never)]
  fn insert(&mut self, kind: WatcherSubKind, logical_path: &LogicalPath, start_time: u64) {
    match &mut self.0 {
      EntrySubscribersInner::Single(existing) => {
        if existing.kind == kind && &existing.logical_path == logical_path {
          existing.start_time = start_time;
          return;
        }
        let prev = existing.clone();
        let mut map = EntrySubMap {
          entries: LogicalPathMap::default(),
          file_count: 0,
          missing_count: 0,
          dir_hop_count: 0,
        };
        map.insert(prev.kind, prev.logical_path, prev.start_time);
        map.insert(kind, logical_path.clone(), start_time);
        self.0 = EntrySubscribersInner::Many(Box::new(map));
      }
      EntrySubscribersInner::Many(map) => {
        map.insert(kind, logical_path.clone(), start_time);
      }
    }
  }

  /// Removes a `(kind, logical_path)` entry. Returns `true` when empty.
  #[inline(never)]
  fn remove(&mut self, kind: WatcherSubKind, logical_path: &LogicalPath) -> bool {
    match &mut self.0 {
      EntrySubscribersInner::Single(existing) => {
        existing.kind == kind && &existing.logical_path == logical_path
      }
      EntrySubscribersInner::Many(map) => map.remove(kind, logical_path),
    }
  }

  pub(crate) fn has_file(&self) -> bool {
    match &self.0 {
      EntrySubscribersInner::Single(sub) => sub.kind.is_file_level(),
      EntrySubscribersInner::Many(map) => map.file_count > 0 || map.dir_hop_count > 0,
    }
  }

  pub(crate) fn has_missing(&self) -> bool {
    match &self.0 {
      EntrySubscribersInner::Single(sub) => sub.kind == WatcherSubKind::Missing,
      EntrySubscribersInner::Many(map) => map.missing_count > 0,
    }
  }

  fn has_file_or_missing(&self) -> bool {
    self.has_file() || self.has_missing()
  }

  fn has_missing_for_logical(&self, logical_path: &LogicalPath) -> bool {
    match &self.0 {
      EntrySubscribersInner::Single(sub) => {
        sub.kind == WatcherSubKind::Missing && &sub.logical_path == logical_path
      }
      EntrySubscribersInner::Many(map) => {
        map.missing_count > 0
          && map
            .entries
            .get(logical_path)
            .is_some_and(|sub| (sub.mask & MASK_MISSING) != 0)
      }
    }
  }

  #[inline(never)]
  fn has_missing_for_normalized_logical(&self, norm_logical: &InternedPath) -> bool {
    match &self.0 {
      EntrySubscribersInner::Single(sub) => {
        sub.kind == WatcherSubKind::Missing && &sub.logical_path.normalized_dir() == norm_logical
      }
      EntrySubscribersInner::Many(map) => {
        map.missing_count > 0
          && map.entries.iter().any(|(logical, sub)| {
            (sub.mask & MASK_MISSING) != 0 && &logical.normalized_dir() == norm_logical
          })
      }
    }
  }

  #[inline(never)]
  fn missing_logical_paths(&self) -> InternedPathSet {
    match &self.0 {
      EntrySubscribersInner::Single(sub) => (sub.kind == WatcherSubKind::Missing)
        .then(|| sub.logical_path.normalized_dir())
        .into_iter()
        .collect(),
      EntrySubscribersInner::Many(map) => {
        if map.missing_count == 0 {
          return InternedPathSet::default();
        }
        map
          .entries
          .iter()
          .filter(|(_, sub)| (sub.mask & MASK_MISSING) != 0)
          .map(|(logical, _)| logical.normalized_dir())
          .collect()
      }
    }
  }

  fn file_or_missing_logical_paths(
    &self,
    include_file: bool,
    include_missing: bool,
  ) -> Vec<LogicalPath> {
    let want = (if include_file { MASK_FILE_LEVEL } else { 0 })
      | (if include_missing { MASK_MISSING } else { 0 });
    self.logical_paths_matching(want)
  }

  #[inline(never)]
  fn logical_paths_matching(&self, want: u8) -> Vec<LogicalPath> {
    if want == 0 {
      return Vec::new();
    }
    match &self.0 {
      EntrySubscribersInner::Single(sub) => {
        if (EntrySubTimes::bit(sub.kind) & want) != 0 {
          vec![sub.logical_path.clone()]
        } else {
          Vec::new()
        }
      }
      EntrySubscribersInner::Many(map) => {
        let active = map.active_mask(want);
        if active == 0 {
          return Vec::new();
        }
        map
          .entries
          .iter()
          .filter(|(_, sub)| (sub.mask & active) != 0)
          .map(|(logical, _)| logical.clone())
          .collect()
      }
    }
  }

  #[inline(never)]
  fn initial_missing_logical_paths(&self) -> Vec<LogicalPath> {
    match &self.0 {
      EntrySubscribersInner::Single(sub) => sub
        .kind
        .is_file_level()
        .then(|| sub.logical_path.clone())
        .into_iter()
        .collect(),
      EntrySubscribersInner::Many(map) => {
        if map.file_count == 0 && map.dir_hop_count == 0 {
          return Vec::new();
        }
        map
          .entries
          .iter()
          .filter(|(_, sub)| (sub.mask & MASK_FILE_LEVEL) != 0 && (sub.mask & MASK_MISSING) == 0)
          .map(|(logical, _)| logical.clone())
          .collect()
      }
    }
  }

  #[inline(never)]
  fn has_unmasked_file(&self) -> bool {
    match &self.0 {
      EntrySubscribersInner::Single(sub) => sub.kind.is_file_level(),
      EntrySubscribersInner::Many(map) => {
        if map.file_count == 0 && map.dir_hop_count == 0 {
          return false;
        }
        if map.missing_count == 0 {
          return true;
        }
        map
          .entries
          .values()
          .any(|sub| (sub.mask & MASK_FILE_LEVEL) != 0 && (sub.mask & MASK_MISSING) == 0)
      }
    }
  }

  fn min_target_start_time(&self) -> Option<u64> {
    self.min_start_time(MASK_FILE_LEVEL | MASK_MISSING)
  }

  fn min_file_start_time(&self) -> Option<u64> {
    self.min_start_time(MASK_FILE_LEVEL)
  }

  #[inline(never)]
  fn min_start_time(&self, want: u8) -> Option<u64> {
    match &self.0 {
      EntrySubscribersInner::Single(sub) => {
        ((EntrySubTimes::bit(sub.kind) & want) != 0).then_some(sub.start_time)
      }
      EntrySubscribersInner::Many(map) => {
        let active = map.active_mask(want);
        if active == 0 {
          return None;
        }
        let mut best: Option<u64> = None;
        for sub in map.entries.values() {
          for (bit, time) in [
            (MASK_FILE, sub.file),
            (MASK_MISSING, sub.missing),
            (MASK_DIR_HOP, sub.dir_hop),
          ] {
            if (active & bit) != 0 && (sub.mask & bit) != 0 {
              best = Some(best.map_or(time, |prev| prev.min(time)));
            }
          }
        }
        best
      }
    }
  }
}

/// Direct-child-entry reverse subscriber table owned by a single `DirectoryWatcher`.
/// Keyed by physical [`TargetPath`] (never `self.path`, which lives in [`DirectorySubscribers`]).
#[derive(Default)]
pub(crate) struct EntrySubscriberTable {
  entries: TargetPathMap<EntrySubscribers>,
  link_contents: InternedPathMap<Arc<OsStr>>,
}

impl EntrySubscriberTable {
  pub(crate) fn remember_link(&mut self, path: &InternedPath, content: &Arc<OsStr>) {
    self
      .link_contents
      .entry(path.clone())
      .or_insert_with(|| Arc::clone(content));
  }

  pub(crate) fn update_link_content(
    &mut self,
    path: &InternedPath,
    content: Option<&OsStr>,
  ) -> bool {
    let Some(content) = content else {
      return self.link_contents.remove(path).is_some();
    };
    if self
      .link_contents
      .get(path)
      .is_some_and(|old| old.as_ref() == content)
    {
      return false;
    }
    self.link_contents.insert(path.clone(), Arc::from(content));
    true
  }

  pub(crate) fn aliased_files(&self) -> impl Iterator<Item = &InternedPath> {
    self
      .entries
      .iter()
      .filter(|(target, subs)| match &subs.0 {
        EntrySubscribersInner::Single(sub) => {
          sub.kind == WatcherSubKind::File && !target.same_spelling_as(&sub.logical_path)
        }
        EntrySubscribersInner::Many(map) => map
          .entries
          .iter()
          .any(|(logical, sub)| sub.mask & MASK_FILE != 0 && !target.same_spelling_as(logical)),
      })
      .map(|(target, _)| target.as_interned())
  }

  pub(crate) fn is_empty(&self) -> bool {
    self.entries.is_empty()
  }

  pub(crate) fn contains(&self, target: &(impl Borrow<InternedPath> + ?Sized)) -> bool {
    self.entries.contains_key(target.borrow())
  }

  pub(crate) fn iter(&self) -> impl Iterator<Item = (&TargetPath, &EntrySubscribers)> {
    self.entries.iter()
  }

  pub(crate) fn keys(&self) -> impl Iterator<Item = &TargetPath> {
    self.entries.keys()
  }

  pub(crate) fn watched_target_paths(&self) -> InternedPathSet {
    self
      .entries
      .keys()
      .map(|target| target.as_interned().clone())
      .collect()
  }

  pub(crate) fn add(
    &mut self,
    target: TargetRef<'_>,
    kind: WatcherSubKind,
    logical_path: &LogicalPath,
    start_time: u64,
  ) {
    match self.entries.entry(target.to_owned()) {
      Entry::Vacant(slot) => {
        slot.insert(EntrySubscribers::single(
          kind,
          logical_path.clone(),
          start_time,
        ));
      }
      Entry::Occupied(mut slot) => {
        slot.get_mut().insert(kind, logical_path, start_time);
      }
    }
  }

  pub(crate) fn remove(
    &mut self,
    target: TargetRef<'_>,
    kind: WatcherSubKind,
    logical_path: &LogicalPath,
  ) {
    if let Entry::Occupied(mut slot) = self.entries.entry(target.to_owned())
      && slot.get_mut().remove(kind, logical_path)
    {
      slot.remove();
      self.link_contents.remove(target.as_interned());
    }
  }

  pub(crate) fn has_file(&self, target: &(impl Borrow<InternedPath> + ?Sized)) -> bool {
    self
      .entries
      .get(target.borrow())
      .is_some_and(EntrySubscribers::has_file)
  }

  pub(crate) fn logical_paths(&self) -> impl Iterator<Item = LogicalPath> + '_ {
    self
      .entries
      .values()
      .flat_map(|subs| subs.file_or_missing_logical_paths(true, true))
  }

  pub(crate) fn has_missing(&self, target: &(impl Borrow<InternedPath> + ?Sized)) -> bool {
    self
      .entries
      .get(target.borrow())
      .is_some_and(EntrySubscribers::has_missing)
  }

  pub(crate) fn has_file_or_missing(&self, target: &(impl Borrow<InternedPath> + ?Sized)) -> bool {
    self
      .entries
      .get(target.borrow())
      .is_some_and(EntrySubscribers::has_file_or_missing)
  }

  pub(crate) fn has_missing_for_logical(
    &self,
    target: TargetRef<'_>,
    logical_path: &LogicalPath,
  ) -> bool {
    self
      .entries
      .get(target.as_interned())
      .is_some_and(|subs| subs.has_missing_for_logical(logical_path))
  }

  pub(crate) fn missing_logical_paths(
    &self,
    target: &(impl Borrow<InternedPath> + ?Sized),
  ) -> InternedPathSet {
    self
      .entries
      .get(target.borrow())
      .map_or_else(InternedPathSet::default, |subs| {
        subs.missing_logical_paths()
      })
  }

  pub(crate) fn has_missing_for_normalized_logical(
    &self,
    target: TargetRef<'_>,
    logical_path: &LogicalPath,
  ) -> bool {
    let norm_logical = logical_path.normalized_dir();
    self
      .entries
      .get(target.as_interned())
      .is_some_and(|subs| subs.has_missing_for_normalized_logical(&norm_logical))
  }

  pub(crate) fn file_or_missing_logical_paths(
    &self,
    target: &(impl Borrow<InternedPath> + ?Sized),
    include_file: bool,
    include_missing: bool,
  ) -> Vec<LogicalPath> {
    self
      .entries
      .get(target.borrow())
      .map_or_else(Vec::new, |subs| {
        subs.file_or_missing_logical_paths(include_file, include_missing)
      })
  }

  pub(crate) fn initial_missing_logical_paths(
    &self,
    target: &(impl Borrow<InternedPath> + ?Sized),
  ) -> Vec<LogicalPath> {
    self
      .entries
      .get(target.borrow())
      .map_or_else(Vec::new, EntrySubscribers::initial_missing_logical_paths)
  }

  pub(crate) fn has_unmasked_file(&self, target: &(impl Borrow<InternedPath> + ?Sized)) -> bool {
    self
      .entries
      .get(target.borrow())
      .is_some_and(EntrySubscribers::has_unmasked_file)
  }

  pub(crate) fn min_target_start_time(
    &self,
    target: &(impl Borrow<InternedPath> + ?Sized),
  ) -> Option<u64> {
    self
      .entries
      .get(target.borrow())
      .and_then(EntrySubscribers::min_target_start_time)
  }

  pub(crate) fn min_file_start_time(
    &self,
    target: &(impl Borrow<InternedPath> + ?Sized),
  ) -> Option<u64> {
    self
      .entries
      .get(target.borrow())
      .and_then(EntrySubscribers::min_file_start_time)
  }

  /// Returns all direct child targets with file-level subscriptions and their
  /// logical paths, used when the owning directory itself is removed/moved so
  /// coalesced removal events (macOS FSEvents, Linux `rename`) still report
  /// removed files (matching Watchpack's `onDirectoryRemoved`).
  pub(crate) fn collect_file_subscribers(&self) -> Vec<(InternedPath, Vec<LogicalPath>)> {
    self
      .entries
      .iter()
      .filter(|(_, subs)| subs.has_file())
      .map(|(target, subs)| {
        (
          target.as_interned().clone(),
          subs.file_or_missing_logical_paths(true, true),
        )
      })
      .collect()
  }
}
