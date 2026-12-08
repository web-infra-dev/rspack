use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};

use super::{WatcherSubKind, WatcherSubscription};
use crate::watcher_manager::normalize_dir_path;

const MASK_FILE: u8 = 1;
const MASK_MISSING: u8 = 2;
const MASK_DIR: u8 = 4;

#[derive(Clone, Copy, Default)]
struct SubTimes {
  mask: u8,
  file: u64,
  missing: u64,
  dir: u64,
}

impl SubTimes {
  fn bit(kind: WatcherSubKind) -> u8 {
    match kind {
      WatcherSubKind::File => MASK_FILE,
      WatcherSubKind::Missing => MASK_MISSING,
      WatcherSubKind::Directory => MASK_DIR,
    }
  }

  fn set(&mut self, kind: WatcherSubKind, start_time: u64) -> bool {
    let bit = Self::bit(kind);
    let added = (self.mask & bit) == 0;
    self.mask |= bit;
    match kind {
      WatcherSubKind::File => self.file = start_time,
      WatcherSubKind::Missing => self.missing = start_time,
      WatcherSubKind::Directory => self.dir = start_time,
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

pub(crate) struct TargetSubMap {
  entries: InternedPathMap<SubTimes>,
  file_count: usize,
  missing_count: usize,
  dir_count: usize,
}

impl TargetSubMap {
  fn adjust_count(&mut self, kind: WatcherSubKind, delta: isize) {
    let slot = match kind {
      WatcherSubKind::File => &mut self.file_count,
      WatcherSubKind::Missing => &mut self.missing_count,
      WatcherSubKind::Directory => &mut self.dir_count,
    };
    *slot = slot.saturating_add_signed(delta);
  }

  fn insert(&mut self, kind: WatcherSubKind, logical_path: InternedPath, start_time: u64) {
    let slot = self.entries.entry(logical_path).or_default();
    if slot.set(kind, start_time) {
      self.adjust_count(kind, 1);
    }
  }

  fn remove(&mut self, kind: WatcherSubKind, logical_path: &InternedPath) -> bool {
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

/// Per-target subscription storage optimized for both single-subscriber paths
/// (inline, zero extra heap allocation) and shared symlink hops (O(1) insert/remove).
pub(crate) enum TargetSubscriptions {
  Single(WatcherSubscription),
  Many(Box<TargetSubMap>),
}

impl TargetSubscriptions {
  pub(crate) fn single(kind: WatcherSubKind, logical_path: InternedPath, start_time: u64) -> Self {
    Self::Single(WatcherSubscription {
      kind,
      logical_path,
      start_time,
    })
  }

  #[inline(never)]
  pub(crate) fn insert(
    &mut self,
    kind: WatcherSubKind,
    logical_path: &InternedPath,
    start_time: u64,
  ) {
    match self {
      Self::Single(existing) => {
        if existing.kind == kind && &existing.logical_path == logical_path {
          existing.start_time = start_time;
          return;
        }
        let prev = existing.clone();
        let mut map = TargetSubMap {
          entries: InternedPathMap::default(),
          file_count: 0,
          missing_count: 0,
          dir_count: 0,
        };
        map.insert(prev.kind, prev.logical_path, prev.start_time);
        map.insert(kind, logical_path.clone(), start_time);
        *self = Self::Many(Box::new(map));
      }
      Self::Many(map) => {
        map.insert(kind, logical_path.clone(), start_time);
      }
    }
  }

  /// Removes a `(kind, logical_path)` entry. Returns `true` when empty.
  #[inline(never)]
  pub(crate) fn remove(&mut self, kind: WatcherSubKind, logical_path: &InternedPath) -> bool {
    match self {
      Self::Single(existing) => existing.kind == kind && &existing.logical_path == logical_path,
      Self::Many(map) => map.remove(kind, logical_path),
    }
  }

  pub(crate) fn has_file(&self) -> bool {
    match self {
      Self::Single(sub) => sub.kind == WatcherSubKind::File,
      Self::Many(map) => map.file_count > 0,
    }
  }

  pub(crate) fn has_missing(&self) -> bool {
    match self {
      Self::Single(sub) => sub.kind == WatcherSubKind::Missing,
      Self::Many(map) => map.missing_count > 0,
    }
  }

  pub(crate) fn has_directory(&self) -> bool {
    match self {
      Self::Single(sub) => sub.kind == WatcherSubKind::Directory,
      Self::Many(map) => map.dir_count > 0,
    }
  }

  pub(crate) fn has_file_or_missing(&self) -> bool {
    self.has_file() || self.has_missing()
  }

  pub(crate) fn has_missing_for_logical(&self, logical_path: &InternedPath) -> bool {
    match self {
      Self::Single(sub) => sub.kind == WatcherSubKind::Missing && &sub.logical_path == logical_path,
      Self::Many(map) => {
        map.missing_count > 0
          && map
            .entries
            .get(logical_path)
            .is_some_and(|sub| (sub.mask & MASK_MISSING) != 0)
      }
    }
  }

  #[inline(never)]
  pub(crate) fn has_missing_for_normalized_logical(&self, norm_logical: &InternedPath) -> bool {
    match self {
      Self::Single(sub) => {
        sub.kind == WatcherSubKind::Missing
          && &normalize_dir_path(&sub.logical_path) == norm_logical
      }
      Self::Many(map) => {
        map.missing_count > 0
          && map.entries.iter().any(|(logical, sub)| {
            (sub.mask & MASK_MISSING) != 0 && &normalize_dir_path(logical) == norm_logical
          })
      }
    }
  }

  #[inline(never)]
  pub(crate) fn logical_directories(&self) -> Vec<InternedPath> {
    match self {
      Self::Single(sub) => (sub.kind == WatcherSubKind::Directory)
        .then(|| sub.logical_path.clone())
        .into_iter()
        .collect(),
      Self::Many(map) => {
        if map.dir_count == 0 {
          return Vec::new();
        }
        map
          .entries
          .iter()
          .filter(|(_, sub)| (sub.mask & MASK_DIR) != 0)
          .map(|(logical, _)| logical.clone())
          .collect()
      }
    }
  }

  #[inline(never)]
  pub(crate) fn missing_logical_paths(&self) -> InternedPathSet {
    match self {
      Self::Single(sub) => (sub.kind == WatcherSubKind::Missing)
        .then(|| normalize_dir_path(&sub.logical_path))
        .into_iter()
        .collect(),
      Self::Many(map) => {
        if map.missing_count == 0 {
          return InternedPathSet::default();
        }
        map
          .entries
          .iter()
          .filter(|(_, sub)| (sub.mask & MASK_MISSING) != 0)
          .map(|(logical, _)| normalize_dir_path(logical))
          .collect()
      }
    }
  }

  #[inline(never)]
  pub(crate) fn file_or_missing_logical_paths(
    &self,
    include_file: bool,
    include_missing: bool,
  ) -> Vec<InternedPath> {
    match self {
      Self::Single(sub) => {
        let matched = match sub.kind {
          WatcherSubKind::File => include_file,
          WatcherSubKind::Missing => include_missing,
          WatcherSubKind::Directory => false,
        };
        if matched {
          vec![sub.logical_path.clone()]
        } else {
          Vec::new()
        }
      }
      Self::Many(map) => {
        let mut want = 0u8;
        if include_file && map.file_count > 0 {
          want |= MASK_FILE;
        }
        if include_missing && map.missing_count > 0 {
          want |= MASK_MISSING;
        }
        if want == 0 {
          return Vec::new();
        }
        map
          .entries
          .iter()
          .filter(|(_, sub)| (sub.mask & want) != 0)
          .map(|(logical, _)| logical.clone())
          .collect()
      }
    }
  }

  #[inline(never)]
  pub(crate) fn initial_missing_logical_paths(&self) -> Vec<InternedPath> {
    match self {
      Self::Single(sub) => (sub.kind == WatcherSubKind::File)
        .then(|| sub.logical_path.clone())
        .into_iter()
        .collect(),
      Self::Many(map) => {
        if map.file_count == 0 {
          return Vec::new();
        }
        map
          .entries
          .iter()
          .filter(|(_, sub)| (sub.mask & (MASK_FILE | MASK_MISSING)) == MASK_FILE)
          .map(|(logical, _)| logical.clone())
          .collect()
      }
    }
  }

  #[inline(never)]
  pub(crate) fn has_unmasked_file(&self) -> bool {
    match self {
      Self::Single(sub) => sub.kind == WatcherSubKind::File,
      Self::Many(map) => {
        if map.file_count == 0 {
          return false;
        }
        if map.missing_count == 0 {
          return true;
        }
        map
          .entries
          .values()
          .any(|sub| (sub.mask & (MASK_FILE | MASK_MISSING)) == MASK_FILE)
      }
    }
  }

  #[inline(never)]
  pub(crate) fn has_unmasked_directory(
    &self,
    finished_at: u64,
    parent_missing_logicals: &InternedPathSet,
  ) -> bool {
    match self {
      Self::Single(sub) => {
        sub.kind == WatcherSubKind::Directory
          && sub.start_time <= finished_at
          && !parent_missing_logicals.contains(&normalize_dir_path(&sub.logical_path))
      }
      Self::Many(map) => {
        if map.dir_count == 0 {
          return false;
        }
        map.entries.iter().any(|(logical, sub)| {
          (sub.mask & MASK_DIR) != 0
            && sub.dir <= finished_at
            && !parent_missing_logicals.contains(&normalize_dir_path(logical))
        })
      }
    }
  }

  pub(crate) fn min_target_start_time(&self) -> Option<u64> {
    match self {
      Self::Single(sub) => {
        matches!(sub.kind, WatcherSubKind::File | WatcherSubKind::Missing).then_some(sub.start_time)
      }
      Self::Many(map) => {
        if map.file_count == 0 && map.missing_count == 0 {
          return None;
        }
        let mut best: Option<u64> = None;
        for sub in map.entries.values() {
          if (sub.mask & MASK_FILE) != 0 {
            best = Some(best.map_or(sub.file, |prev| prev.min(sub.file)));
          }
          if (sub.mask & MASK_MISSING) != 0 {
            best = Some(best.map_or(sub.missing, |prev| prev.min(sub.missing)));
          }
        }
        best
      }
    }
  }

  pub(crate) fn min_file_start_time(&self) -> Option<u64> {
    match self {
      Self::Single(sub) => (sub.kind == WatcherSubKind::File).then_some(sub.start_time),
      Self::Many(map) => {
        if map.file_count == 0 {
          return None;
        }
        let mut best: Option<u64> = None;
        for sub in map.entries.values() {
          if (sub.mask & MASK_FILE) != 0 {
            best = Some(best.map_or(sub.file, |prev| prev.min(sub.file)));
          }
        }
        best
      }
    }
  }

  pub(crate) fn min_directory_start_time(&self) -> Option<u64> {
    match self {
      Self::Single(sub) => (sub.kind == WatcherSubKind::Directory).then_some(sub.start_time),
      Self::Many(map) => {
        if map.dir_count == 0 {
          return None;
        }
        let mut best: Option<u64> = None;
        for sub in map.entries.values() {
          if (sub.mask & MASK_DIR) != 0 {
            best = Some(best.map_or(sub.dir, |prev| prev.min(sub.dir)));
          }
        }
        best
      }
    }
  }
}
