use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
use slotmap::SlotMap;
use smallvec::SmallVec;

use super::types::{
  ChildDirState, DirId, ExternalEntryKind, FileLinkTarget, SubConsumer, SubId, SubTarget,
  Subscription, SymlinkFileBinding,
};
use crate::{
  paths::{LogicalPath, normalize_dir_path},
  scan::ScanState,
  time::{FileRecord, FileTime},
};

/// Single-directory autonomous node in [`super::DirGraph`].
/// Owns only direct child snapshot records and incoming/outgoing subscription edge IDs.
pub struct DirNode {
  pub(crate) id: DirId,
  pub path: InternedPath,
  pub(crate) refs: usize,

  pub(crate) files: InternedPathMap<FileRecord>,
  pub(crate) directories: InternedPathMap<ChildDirState>,
  pub(crate) directory_safe_times: InternedPathMap<u64>,
  pub(crate) removed_times: InternedPathMap<u64>,
  pub(crate) removed_evicted_until: u64,
  pub(crate) last_removal: u64,

  pub(crate) self_subs: SmallVec<[SubId; 2]>,
  pub(crate) entry_subs: InternedPathMap<SmallVec<[SubId; 2]>>,

  pub(crate) nested_watching: bool,
  pub(crate) watch_depth: i64,
  pub(crate) exists_on_disk: bool,
  pub(crate) is_symlink_dir: bool,
  pub(crate) last_watch_event: u64,
  pub(crate) observed_dir_time: Option<FileTime>,

  pub(crate) context_files: InternedPathSet,
  pub(crate) parent_guard: Option<SubId>,
  pub(crate) symlink_file_targets: InternedPathMap<SymlinkFileBinding>,

  pub(crate) scan: ScanState,
}

impl DirNode {
  pub(crate) fn new(
    id: DirId,
    path: InternedPath,
    exists_on_disk: bool,
    is_symlink_dir: bool,
  ) -> Self {
    Self {
      id,
      path: normalize_dir_path(&path),
      refs: 0,
      files: InternedPathMap::default(),
      directories: InternedPathMap::default(),
      directory_safe_times: InternedPathMap::default(),
      removed_times: InternedPathMap::default(),
      removed_evicted_until: 0,
      last_removal: 0,
      self_subs: SmallVec::new(),
      entry_subs: InternedPathMap::default(),
      nested_watching: false,
      watch_depth: -1,
      exists_on_disk,
      is_symlink_dir,
      last_watch_event: 0,
      observed_dir_time: None,
      context_files: InternedPathSet::default(),
      parent_guard: None,
      symlink_file_targets: InternedPathMap::default(),
      scan: ScanState::new(),
    }
  }

  #[cfg(feature = "testing")]
  pub fn new_for_testing(path: InternedPath) -> Self {
    let norm = normalize_dir_path(&path);
    let (exists, is_sym, _) =
      crate::time::probe_directory(crate::paths::os_dir_path(&norm).as_ref());
    Self::new(DirId::default(), norm, exists, is_sym)
  }

  #[cfg(feature = "testing")]
  pub fn exists_on_disk(&self) -> bool {
    self.exists_on_disk
  }

  #[cfg(feature = "testing")]
  pub fn removed_times_contains(&self, path: &InternedPath) -> bool {
    self.removed_times.contains_key(path)
  }

  #[cfg(feature = "testing")]
  pub fn removed_times_len(&self) -> usize {
    self.removed_times.len()
  }

  #[cfg(feature = "testing")]
  pub fn insert_removed_time_for_testing(&mut self, path: InternedPath, ts: u64) {
    self.removed_times.insert(path, ts);
  }

  #[cfg(feature = "testing")]
  pub fn insert_context_file_for_testing(&mut self, path: InternedPath) -> bool {
    self.context_files.insert(path)
  }

  #[cfg(feature = "testing")]
  pub fn directory_safe_times_contains(&self, path: &InternedPath) -> bool {
    self.directory_safe_times.contains_key(path)
  }

  pub(crate) fn scan(&self) -> &ScanState {
    &self.scan
  }

  pub(crate) fn scan_mut(&mut self) -> &mut ScanState {
    &mut self.scan
  }

  pub(crate) fn mark_exists_on_disk(&mut self, exists: bool) {
    self.exists_on_disk = exists;
  }

  pub(crate) fn has_explicit_directory_sub(&self, subs: &SlotMap<SubId, Subscription>) -> bool {
    self.self_subs.iter().any(|&id| {
      subs
        .get(id)
        .is_some_and(|s| !s.closed && matches!(s.consumer, SubConsumer::ExternalDir { .. }))
    })
  }

  pub(crate) fn has_missing_dir_sub(&self, subs: &SlotMap<SubId, Subscription>) -> bool {
    self.self_subs.iter().any(|&id| {
      subs
        .get(id)
        .is_some_and(|s| !s.closed && matches!(s.consumer, SubConsumer::MissingDir { .. }))
    })
  }

  pub(crate) fn has_nested_parent(&self, subs: &SlotMap<SubId, Subscription>) -> bool {
    self.self_subs.iter().any(|&id| {
      subs
        .get(id)
        .is_some_and(|s| !s.closed && matches!(s.consumer, SubConsumer::NestedChild { .. }))
    })
  }

  pub(crate) fn parent_context_dir(&self, subs: &SlotMap<SubId, Subscription>) -> Option<DirId> {
    self.self_subs.iter().find_map(|&id| {
      let sub = subs.get(id)?;
      if sub.closed {
        return None;
      }
      match sub.consumer {
        SubConsumer::NestedChild { parent_dir } => Some(parent_dir),
        _ => None,
      }
    })
  }

  pub(crate) fn is_active_directory(&self, subs: &SlotMap<SubId, Subscription>) -> bool {
    self.has_explicit_directory_sub(subs) || self.has_nested_parent(subs)
  }

  pub(crate) fn has_any_external_sub(&self, subs: &SlotMap<SubId, Subscription>) -> bool {
    self.self_subs.iter().any(|&id| {
      subs.get(id).is_some_and(|s| {
        !s.closed
          && matches!(
            s.consumer,
            SubConsumer::ExternalDir { .. } | SubConsumer::MissingDir { .. }
          )
      })
    }) || self.entry_subs.values().any(|list| {
      list.iter().any(|&id| {
        subs
          .get(id)
          .is_some_and(|s| !s.closed && matches!(s.consumer, SubConsumer::ExternalEntry { .. }))
      })
    })
  }

  pub(crate) fn is_guard_only(&self, subs: &SlotMap<SubId, Subscription>) -> bool {
    let has_live_self = self
      .self_subs
      .iter()
      .any(|&id| subs.get(id).is_some_and(|s| !s.closed));
    if has_live_self {
      return false;
    }
    self.entry_subs.values().flatten().all(|&id| {
      subs
        .get(id)
        .is_some_and(|s| s.closed || matches!(s.consumer, SubConsumer::ParentGuard { .. }))
    })
  }

  pub(crate) fn logical_directories(
    &self,
    subs: &SlotMap<SubId, Subscription>,
  ) -> Vec<LogicalPath> {
    self
      .self_subs
      .iter()
      .filter_map(|&id| subs.get(id))
      .filter(|s| !s.closed)
      .filter_map(|s| match &s.consumer {
        SubConsumer::ExternalDir { logical } => Some(logical.clone()),
        _ => None,
      })
      .collect()
  }

  pub(crate) fn missing_dir_logicals(
    &self,
    subs: &SlotMap<SubId, Subscription>,
  ) -> Vec<LogicalPath> {
    self
      .self_subs
      .iter()
      .filter_map(|&id| subs.get(id))
      .filter(|s| !s.closed)
      .filter_map(|s| match &s.consumer {
        SubConsumer::MissingDir { logical } => Some(logical.clone()),
        _ => None,
      })
      .collect()
  }

  pub(crate) fn min_directory_start_time(
    &self,
    subs: &SlotMap<SubId, Subscription>,
  ) -> Option<u64> {
    self
      .self_subs
      .iter()
      .filter_map(|&id| subs.get(id))
      .filter(|s| !s.closed && matches!(s.consumer, SubConsumer::ExternalDir { .. }))
      .map(|s| s.start_time)
      .min()
  }

  pub(crate) fn has_unmasked_dir_sub(
    &self,
    subs: &SlotMap<SubId, Subscription>,
    finished_at: u64,
    parent_missing_logicals: &InternedPathSet,
  ) -> bool {
    self.self_subs.iter().filter_map(|&id| subs.get(id)).any(|s| {
      !s.closed
        && s.start_time <= finished_at
        && matches!(&s.consumer, SubConsumer::ExternalDir { logical } if !parent_missing_logicals.contains(&logical.normalized_dir()))
    })
  }

  pub(crate) fn watched_target_paths(
    &self,
    subs: &SlotMap<SubId, Subscription>,
  ) -> InternedPathSet {
    self
      .entry_subs
      .iter()
      .filter(|(_, list)| {
        list.iter().any(|&id| {
          subs
            .get(id)
            .is_some_and(|s| !s.closed && matches!(s.consumer, SubConsumer::ExternalEntry { .. }))
        })
      })
      .map(|(entry, _)| entry.clone())
      .collect()
  }

  pub(crate) fn has_entry_sub(
    &self,
    subs: &SlotMap<SubId, Subscription>,
    entry: &InternedPath,
  ) -> bool {
    self.entry_subs.get(entry).is_some_and(|list| {
      list.iter().any(|&id| {
        subs
          .get(id)
          .is_some_and(|s| !s.closed && matches!(s.consumer, SubConsumer::ExternalEntry { .. }))
      })
    })
  }

  pub(crate) fn has_any_entry_subscriber(&self, subs: &SlotMap<SubId, Subscription>) -> bool {
    self.entry_subs.values().flatten().any(|&id| {
      subs
        .get(id)
        .is_some_and(|s| !s.closed && matches!(s.consumer, SubConsumer::ExternalEntry { .. }))
    })
  }

  pub(crate) fn has_file(&self, subs: &SlotMap<SubId, Subscription>, entry: &InternedPath) -> bool {
    self.entry_subs.get(entry).is_some_and(|list| {
      list.iter().any(|&id| {
        subs.get(id).is_some_and(|s| {
          !s.closed
            && matches!(
              s.consumer,
              SubConsumer::ExternalEntry { kind, .. } if kind.is_file_level()
            )
        })
      })
    })
  }

  pub(crate) fn has_explicit_file(
    &self,
    subs: &SlotMap<SubId, Subscription>,
    entry: &InternedPath,
  ) -> bool {
    self.entry_subs.get(entry).is_some_and(|list| {
      list.iter().any(|&id| {
        subs.get(id).is_some_and(|s| {
          !s.closed
            && matches!(
              s.consumer,
              SubConsumer::ExternalEntry { kind, .. } if kind.is_file_subscription()
            )
        })
      })
    })
  }

  pub(crate) fn has_missing(
    &self,
    subs: &SlotMap<SubId, Subscription>,
    entry: &InternedPath,
  ) -> bool {
    self.entry_subs.get(entry).is_some_and(|list| {
      list.iter().any(|&id| {
        subs.get(id).is_some_and(|s| {
          !s.closed
            && matches!(
              s.consumer,
              SubConsumer::ExternalEntry {
                kind: ExternalEntryKind::Missing,
                ..
              }
            )
        })
      })
    })
  }

  pub(crate) fn has_missing_for_logical(
    &self,
    subs: &SlotMap<SubId, Subscription>,
    entry: &InternedPath,
    logical_path: &LogicalPath,
  ) -> bool {
    self.entry_subs.get(entry).is_some_and(|list| {
      list.iter().any(|&id| {
        subs.get(id).is_some_and(|s| {
          !s.closed
            && matches!(
              &s.consumer,
              SubConsumer::ExternalEntry {
                kind: ExternalEntryKind::Missing,
                logical,
              } if logical == logical_path
            )
        })
      })
    })
  }

  pub(crate) fn has_missing_for_normalized_logical(
    &self,
    subs: &SlotMap<SubId, Subscription>,
    entry: &InternedPath,
    logical_path: &LogicalPath,
  ) -> bool {
    let norm_logical = logical_path.normalized_dir();
    self.entry_subs.get(entry).is_some_and(|list| {
      list.iter().any(|&id| {
        subs.get(id).is_some_and(|s| {
          !s.closed
            && matches!(
              &s.consumer,
              SubConsumer::ExternalEntry {
                kind: ExternalEntryKind::Missing,
                logical,
              } if logical.normalized_dir() == norm_logical
            )
        })
      })
    })
  }

  pub(crate) fn missing_logical_paths(
    &self,
    subs: &SlotMap<SubId, Subscription>,
    entry: &InternedPath,
  ) -> InternedPathSet {
    self
      .entry_subs
      .get(entry)
      .map_or_else(InternedPathSet::default, |list| {
        list
          .iter()
          .filter_map(|&id| subs.get(id))
          .filter(|s| !s.closed)
          .filter_map(|s| match &s.consumer {
            SubConsumer::ExternalEntry {
              kind: ExternalEntryKind::Missing,
              logical,
            } => Some(logical.normalized_dir()),
            _ => None,
          })
          .collect()
      })
  }

  pub(crate) fn file_logical_paths(
    &self,
    subs: &SlotMap<SubId, Subscription>,
    entry: &InternedPath,
  ) -> Vec<LogicalPath> {
    self.entry_subs.get(entry).map_or_else(Vec::new, |list| {
      list
        .iter()
        .filter_map(|&id| subs.get(id))
        .filter(|s| !s.closed)
        .filter_map(|s| match &s.consumer {
          SubConsumer::ExternalEntry { kind, logical } if kind.is_file_subscription() => {
            Some(logical.clone())
          }
          _ => None,
        })
        .collect()
    })
  }

  pub(crate) fn all_file_logical_paths(
    &self,
    subs: &SlotMap<SubId, Subscription>,
  ) -> Vec<LogicalPath> {
    self
      .entry_subs
      .values()
      .flatten()
      .filter_map(|&id| subs.get(id))
      .filter(|s| !s.closed)
      .filter_map(|s| match &s.consumer {
        SubConsumer::ExternalEntry { kind, logical } if kind.is_file_subscription() => {
          Some(logical.clone())
        }
        _ => None,
      })
      .collect()
  }

  pub(crate) fn file_or_missing_logical_paths(
    &self,
    subs: &SlotMap<SubId, Subscription>,
    entry: &InternedPath,
    include_file: bool,
    include_missing: bool,
  ) -> Vec<LogicalPath> {
    if !include_file && !include_missing {
      return Vec::new();
    }
    self.entry_subs.get(entry).map_or_else(Vec::new, |list| {
      list
        .iter()
        .filter_map(|&id| subs.get(id))
        .filter(|s| !s.closed)
        .filter_map(|s| match &s.consumer {
          SubConsumer::ExternalEntry { kind, logical } => {
            let matched = match kind {
              ExternalEntryKind::Missing => include_missing,
              ExternalEntryKind::File | ExternalEntryKind::FileHop | ExternalEntryKind::DirHop => {
                include_file
              }
            };
            matched.then(|| logical.clone())
          }
          _ => None,
        })
        .collect()
    })
  }

  pub(crate) fn initial_missing_logical_paths(
    &self,
    subs: &SlotMap<SubId, Subscription>,
    entry: &InternedPath,
  ) -> Vec<LogicalPath> {
    let Some(list) = self.entry_subs.get(entry) else {
      return Vec::new();
    };
    let mut out = Vec::new();
    for &id in list {
      let Some(sub) = subs.get(id) else {
        continue;
      };
      if sub.closed {
        continue;
      }
      if let SubConsumer::ExternalEntry { kind, logical } = &sub.consumer
        && kind.is_file_level()
        && !self.has_missing_for_logical(subs, entry, logical)
      {
        out.push(logical.clone());
      }
    }
    out
  }

  pub(crate) fn has_unmasked_file(
    &self,
    subs: &SlotMap<SubId, Subscription>,
    entry: &InternedPath,
  ) -> bool {
    let Some(list) = self.entry_subs.get(entry) else {
      return false;
    };
    list.iter().any(|&id| {
      subs.get(id).is_some_and(|s| {
        !s.closed
          && matches!(&s.consumer, SubConsumer::ExternalEntry { kind, logical } if kind.is_file_level() && !self.has_missing_for_logical(subs, entry, logical))
      })
    })
  }

  pub(crate) fn min_target_start_time(
    &self,
    subs: &SlotMap<SubId, Subscription>,
    entry: &InternedPath,
  ) -> Option<u64> {
    self.entry_subs.get(entry).and_then(|list| {
      list
        .iter()
        .filter_map(|&id| subs.get(id))
        .filter(|s| !s.closed && matches!(s.consumer, SubConsumer::ExternalEntry { .. }))
        .map(|s| s.start_time)
        .min()
    })
  }

  pub(crate) fn min_file_start_time(
    &self,
    subs: &SlotMap<SubId, Subscription>,
    entry: &InternedPath,
  ) -> Option<u64> {
    self.entry_subs.get(entry).and_then(|list| {
      list
        .iter()
        .filter_map(|&id| subs.get(id))
        .filter(|s| {
          !s.closed
            && matches!(
              s.consumer,
              SubConsumer::ExternalEntry { kind, .. } if kind.is_file_level()
            )
        })
        .map(|s| s.start_time)
        .min()
    })
  }

  pub(crate) fn aliased_files<'a>(
    &'a self,
    subs: &'a SlotMap<SubId, Subscription>,
  ) -> impl Iterator<Item = &'a InternedPath> + 'a {
    self
      .entry_subs
      .iter()
      .filter(move |(entry, list)| {
        list.iter().any(|&id| {
          subs.get(id).is_some_and(|s| {
            !s.closed
              && matches!(
                &s.consumer,
                SubConsumer::ExternalEntry {
                  kind: ExternalEntryKind::File,
                  logical,
                } if *entry != logical.as_interned()
              )
          })
        })
      })
      .map(|(entry, _)| entry)
  }

  pub(crate) fn collect_file_subscribers(
    &self,
    subs: &SlotMap<SubId, Subscription>,
  ) -> Vec<(InternedPath, Vec<LogicalPath>)> {
    self
      .entry_subs
      .keys()
      .filter(|entry| self.has_file(subs, entry))
      .map(|entry| {
        (
          entry.clone(),
          self.file_or_missing_logical_paths(subs, entry, true, true),
        )
      })
      .collect()
  }

  pub(crate) fn has_parent_guard_for(
    &self,
    subs: &SlotMap<SubId, Subscription>,
    child_norm: &InternedPath,
  ) -> bool {
    self.entry_subs.get(child_norm).is_some_and(|list| {
      list.iter().any(|&id| {
        subs
          .get(id)
          .is_some_and(|s| !s.closed && matches!(s.consumer, SubConsumer::ParentGuard { .. }))
      })
    })
  }

  /// Recomputes `watch_depth` and `nested_watching` from `self_subs`.
  /// Returns `true` if `nested_watching` transitioned from `false` to `true`.
  pub(crate) fn recompute_nesting(
    &mut self,
    subs: &SlotMap<SubId, Subscription>,
    closed_subs: &mut Vec<SubId>,
  ) -> bool {
    let next_depth = self
      .self_subs
      .iter()
      .filter_map(|&id| subs.get(id))
      .filter(|s| !s.closed)
      .filter_map(|s| match s.target {
        SubTarget::SelfDir { depth } => Some(i64::from(depth)),
        SubTarget::Entry(_) => None,
      })
      .max()
      .unwrap_or(-1);

    if next_depth == self.watch_depth {
      return false;
    }
    let was_nested = self.nested_watching;
    self.watch_depth = next_depth;
    let now_nested = next_depth > 0;
    self.nested_watching = now_nested;
    if was_nested && !now_nested {
      self.stop_descending(closed_subs);
      self.context_files.clear();
      for (_, binding) in self.symlink_file_targets.drain() {
        if let FileLinkTarget::Watched { sub, .. } = binding.target {
          closed_subs.push(sub);
        }
      }
    }
    !was_nested && now_nested
  }

  pub(crate) fn stop_descending(&mut self, closed_subs: &mut Vec<SubId>) {
    for state in self.directories.values_mut() {
      let prev = std::mem::replace(state, ChildDirState::KnownOnly);
      if let ChildDirState::Nested { sub } = prev {
        closed_subs.push(sub);
      }
    }
  }
}
