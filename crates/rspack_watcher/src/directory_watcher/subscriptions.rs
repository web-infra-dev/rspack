use rspack_paths::{InternedPath, InternedPathSet};
use rspack_util::fx_hash::FxHashMap;

use super::{WatcherSubKind, WatcherSubscription};
use crate::watcher_manager::normalize_dir_path;

pub(crate) struct TargetSubMap {
  entries: FxHashMap<(WatcherSubKind, InternedPath), u64>,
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
    let key = (kind, logical_path);
    if let Some(existing) = self.entries.get_mut(&key) {
      *existing = start_time;
    } else {
      self.entries.insert(key, start_time);
      self.adjust_count(kind, 1);
    }
  }

  fn remove(&mut self, kind: WatcherSubKind, logical_path: &InternedPath) -> bool {
    let key = (kind, logical_path.clone());
    if self.entries.remove(&key).is_some() {
      self.adjust_count(kind, -1);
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
          entries: FxHashMap::default(),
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
            .contains_key(&(WatcherSubKind::Missing, logical_path.clone()))
      }
    }
  }

  pub(crate) fn has_missing_for_normalized_logical(&self, norm_logical: &InternedPath) -> bool {
    match self {
      Self::Single(sub) => {
        sub.kind == WatcherSubKind::Missing
          && &normalize_dir_path(&sub.logical_path) == norm_logical
      }
      Self::Many(map) => {
        map.missing_count > 0
          && map.entries.keys().any(|(kind, logical)| {
            *kind == WatcherSubKind::Missing && &normalize_dir_path(logical) == norm_logical
          })
      }
    }
  }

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
          .keys()
          .filter(|(kind, _)| *kind == WatcherSubKind::Directory)
          .map(|(_, logical)| logical.clone())
          .collect()
      }
    }
  }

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
          .keys()
          .filter(|(kind, _)| *kind == WatcherSubKind::Missing)
          .map(|(_, logical)| normalize_dir_path(logical))
          .collect()
      }
    }
  }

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
        let need_file = include_file && map.file_count > 0;
        let need_missing = include_missing && map.missing_count > 0;
        if !need_file && !need_missing {
          return Vec::new();
        }
        let needs_dedup = need_file && need_missing;
        let cap = if need_file { map.file_count } else { 0 }
          + if need_missing { map.missing_count } else { 0 };
        let mut logicals = Vec::with_capacity(cap);
        let mut seen = needs_dedup.then(InternedPathSet::default);
        for (kind, logical) in map.entries.keys() {
          let matched = match kind {
            WatcherSubKind::File => need_file,
            WatcherSubKind::Missing => need_missing,
            WatcherSubKind::Directory => false,
          };
          if matched && seen.as_mut().is_none_or(|set| set.insert(logical.clone())) {
            logicals.push(logical.clone());
          }
        }
        logicals
      }
    }
  }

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
        let mut logicals = Vec::with_capacity(map.file_count);
        for (kind, logical) in map.entries.keys() {
          if *kind == WatcherSubKind::File
            && (map.missing_count == 0
              || !map
                .entries
                .contains_key(&(WatcherSubKind::Missing, logical.clone())))
          {
            logicals.push(logical.clone());
          }
        }
        logicals
      }
    }
  }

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
        map.entries.keys().any(|(kind, logical)| {
          *kind == WatcherSubKind::File
            && !map
              .entries
              .contains_key(&(WatcherSubKind::Missing, logical.clone()))
        })
      }
    }
  }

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
        map.entries.iter().any(|((kind, logical), &start_time)| {
          *kind == WatcherSubKind::Directory
            && start_time <= finished_at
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
        map
          .entries
          .iter()
          .filter(|((kind, _), _)| matches!(kind, WatcherSubKind::File | WatcherSubKind::Missing))
          .map(|(_, &start_time)| start_time)
          .min()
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
        map
          .entries
          .iter()
          .filter(|((kind, _), _)| *kind == WatcherSubKind::File)
          .map(|(_, &start_time)| start_time)
          .min()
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
        map
          .entries
          .iter()
          .filter(|((kind, _), _)| *kind == WatcherSubKind::Directory)
          .map(|(_, &start_time)| start_time)
          .min()
      }
    }
  }
}
