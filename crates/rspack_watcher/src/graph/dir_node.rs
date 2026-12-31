use std::time::SystemTime;

use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
use rspack_util::time::current_time;
use slotmap::SlotMap;
use smallvec::SmallVec;

use super::{
  engine::WatcherEngine,
  live_stat::ActiveStat,
  types::{
    DirId, FileLink, OsWatchId, RealChain, ScopeId, SubConsumer, SubId, SubTarget, Subscription,
  },
};
use crate::{
  paths::{normalize_dir_path, os_dir_path},
  scan::{ScanMode, ScanState},
  time::{FileRecord, FileTime, ReportedBaseline, mtime_to_millis},
};

pub(crate) const MAX_REMOVED_ENTRIES: usize = 1024;
pub(crate) const REMOVED_RETENTION_MS: u64 = 600_000;

#[derive(Debug, Clone)]
pub(crate) enum ChildDirState {
  KnownOnly {
    real_path: Option<InternedPath>,
  },
  Nested {
    sub: SubId,
    followed_real_path: Option<InternedPath>,
  },
}

impl ChildDirState {
  pub(crate) fn real_path(&self) -> Option<&InternedPath> {
    match self {
      Self::KnownOnly { real_path } => real_path.as_ref(),
      Self::Nested {
        followed_real_path, ..
      } => followed_real_path.as_ref(),
    }
  }

  pub(super) fn is_known_symlink(&self) -> bool {
    matches!(self, Self::KnownOnly { real_path: Some(_) })
  }
}

#[derive(Debug, Clone)]
pub(crate) enum FileLinkTarget {
  Watched { real_path: InternedPath, sub: SubId },
  Ignored(InternedPath),
}

impl FileLinkTarget {
  pub(crate) fn watched_path(&self) -> Option<&InternedPath> {
    match self {
      Self::Watched { real_path, .. } => Some(real_path),
      Self::Ignored(_) => None,
    }
  }

  pub(crate) fn matches_file_link(&self, link: &FileLink) -> bool {
    match (self, link) {
      (Self::Watched { real_path, .. }, FileLink::Resolved(p)) => real_path == p,
      (Self::Ignored(a), FileLink::Ignored(b)) => a == b,
      _ => false,
    }
  }
}

#[derive(Debug, Clone)]
pub(crate) struct SymlinkFileBinding {
  pub(crate) target: FileLinkTarget,
  pub(crate) target_missing: bool,
}

/// Single-directory autonomous node in `WatcherEngine`'s graph.
/// Owns only direct child records and edge IDs (never touches other `DirNode`s).
pub(crate) struct DirNode {
  pub(crate) id: DirId,
  pub(crate) path: InternedPath,
  pub(crate) refs: usize,
  pub(crate) os_watch: Option<OsWatchId>,

  pub(crate) files: InternedPathMap<FileRecord>,
  pub(crate) directories: InternedPathMap<ChildDirState>,
  pub(crate) directory_safe_times: InternedPathMap<u64>,
  pub(crate) removed_times: InternedPathMap<u64>,
  pub(crate) removed_evicted_until: u64,

  pub(crate) self_subs: SmallVec<[SubId; 2]>,
  pub(crate) entry_subs: InternedPathMap<SmallVec<[SubId; 2]>>,

  pub(crate) nested_watching: bool,
  pub(crate) watch_depth: i64,
  pub(crate) exists: bool,
  pub(crate) is_symlink_dir: bool,
  pub(crate) removal_reported: bool,
  pub(crate) replaced_on_disk: bool,
  pub(crate) removals: u64,
  pub(crate) last_watch_event: u64,
  pub(crate) last_removal: u64,
  pub(crate) observed_dir_time: Option<FileTime>,

  pub(crate) parent_guard: Option<SubId>,
  pub(crate) symlink_file_targets: InternedPathMap<SymlinkFileBinding>,

  pub(crate) scope: Option<ScopeId>,
  pub(crate) real_chain: Option<RealChain>,
  pub(crate) promoting_nested_symlinks: InternedPathSet,

  pub(crate) scan: ScanState,
  pub(crate) active_stats: InternedPathMap<ActiveStat>,
}

impl DirNode {
  pub(crate) fn new(id: DirId, path: InternedPath, exists: bool, is_symlink_dir: bool) -> Self {
    Self {
      id,
      path: normalize_dir_path(&path),
      refs: 0,
      os_watch: None,
      files: InternedPathMap::default(),
      directories: InternedPathMap::default(),
      directory_safe_times: InternedPathMap::default(),
      removed_times: InternedPathMap::default(),
      removed_evicted_until: 0,
      self_subs: SmallVec::new(),
      entry_subs: InternedPathMap::default(),
      nested_watching: false,
      watch_depth: -1,
      exists,
      is_symlink_dir,
      removal_reported: false,
      replaced_on_disk: false,
      removals: 0,
      last_watch_event: 0,
      last_removal: 0,
      observed_dir_time: None,
      parent_guard: None,
      symlink_file_targets: InternedPathMap::default(),
      scope: None,
      real_chain: None,
      promoting_nested_symlinks: InternedPathSet::default(),
      scan: ScanState::new(),
      active_stats: InternedPathMap::default(),
    }
  }

  pub(crate) fn owner_path(path: &InternedPath) -> Option<InternedPath> {
    path
      .parent()
      .map(|parent| normalize_dir_path(&InternedPath::from(parent)))
  }

  pub(crate) fn descends(&self) -> bool {
    self.nested_watching && self.watch_depth > 0
  }

  pub(crate) fn local_safe_time(&self) -> u64 {
    self.local_safe_time_with(crate::time::fs_accuracy())
  }

  pub(crate) fn local_safe_time_with(&self, accuracy: u64) -> u64 {
    let mut safe = self
      .last_watch_event
      .max(self.last_removal)
      .max(self.removed_evicted_until)
      .max(
        self
          .observed_dir_time
          .map_or(0, |ft| ft.narrowed_with(accuracy).safe_time),
      );
    for rec in self.files.values() {
      if let Some(ft) = rec.time {
        safe = safe.max(ft.narrowed_with(accuracy).safe_time);
      }
    }
    for &dir_safe in self.directory_safe_times.values() {
      safe = safe.max(dir_safe);
    }
    for &removed_at in self.removed_times.values() {
      safe = safe.max(removed_at);
    }
    safe
  }

  pub(crate) fn watched_entry_paths(&self) -> InternedPathSet {
    self.entry_subs.keys().cloned().collect()
  }

  pub(crate) fn has_entry_sub(&self, entry: &InternedPath) -> bool {
    self
      .entry_subs
      .get(entry)
      .is_some_and(|list| !list.is_empty())
  }

  pub(crate) fn has_file_level_sub(
    &self,
    entry: &InternedPath,
    subs: &SlotMap<SubId, Subscription>,
  ) -> bool {
    self.entry_subs.get(entry).is_some_and(|list| {
      list.iter().any(|&id| {
        subs.get(id).is_some_and(|s| {
          s.is_active()
            && matches!(
              s.consumer,
              SubConsumer::ExternalEntry {
                kind: super::ExternalEntryKind::File
                  | super::ExternalEntryKind::FileHop
                  | super::ExternalEntryKind::DirHop,
                ..
              }
            )
        })
      })
    })
  }

  pub(crate) fn has_entry_removal_sub(
    &self,
    entry: &InternedPath,
    subs: &SlotMap<SubId, Subscription>,
  ) -> bool {
    self.entry_subs.get(entry).is_some_and(|list| {
      list.iter().any(|&id| {
        subs.get(id).is_some_and(|s| {
          s.is_active()
            && match s.consumer {
              SubConsumer::ExternalEntry { .. } | SubConsumer::SymlinkFileTarget { .. } => true,
              SubConsumer::ParentGuard { .. }
              | SubConsumer::ExternalDir { .. }
              | SubConsumer::NestedChild { .. } => false,
            }
        })
      })
    })
  }

  pub(crate) fn has_parent_guard_sub(&self, subs: &SlotMap<SubId, Subscription>) -> bool {
    self.entry_subs.values().any(|list| {
      list.iter().any(|&id| {
        subs
          .get(id)
          .is_some_and(|s| s.is_active() && matches!(s.consumer, SubConsumer::ParentGuard { .. }))
      })
    })
  }

  pub(crate) fn has_external_sub(&self, subs: &SlotMap<SubId, Subscription>) -> bool {
    self.self_subs.iter().any(|&id| {
      subs
        .get(id)
        .is_some_and(|s| s.is_active() && matches!(s.consumer, SubConsumer::ExternalDir { .. }))
    })
  }

  pub(crate) fn has_any_external_sub(&self, subs: &SlotMap<SubId, Subscription>) -> bool {
    self.self_subs.iter().any(|&id| {
      subs
        .get(id)
        .is_some_and(|s| s.is_active() && matches!(s.consumer, SubConsumer::ExternalDir { .. }))
    }) || self.entry_subs.values().any(|list| {
      list.iter().any(|&id| {
        subs
          .get(id)
          .is_some_and(|s| s.is_active() && matches!(s.consumer, SubConsumer::ExternalEntry { .. }))
      })
    })
  }

  pub(crate) fn min_dir_start_time(&self, subs: &SlotMap<SubId, Subscription>) -> Option<u64> {
    self
      .self_subs
      .iter()
      .filter_map(|&id| subs.get(id))
      .filter(|s| s.is_active())
      .map(|s| s.start_time)
      .min()
  }

  pub(crate) fn record_observed_dir_time(&mut self, dir_time: FileTime) {
    if self
      .observed_dir_time
      .is_none_or(|prev| dir_time.narrowed().safe_time >= prev.narrowed().safe_time)
    {
      self.observed_dir_time = Some(dir_time);
    }
  }

  pub(crate) fn mark_watch_event(&mut self, ts: u64) {
    self.last_watch_event = self.last_watch_event.max(ts);
  }

  pub(crate) fn record_removal_timestamp(&mut self, norm: InternedPath) {
    let now = current_time();
    self.last_removal = self.last_removal.max(now);
    if self.removed_times.len() >= MAX_REMOVED_ENTRIES {
      let cutoff = now.saturating_sub(REMOVED_RETENTION_MS);
      self.removed_times.retain(|_, &mut recorded_at| {
        if recorded_at >= cutoff {
          true
        } else {
          self.removed_evicted_until = self.removed_evicted_until.max(recorded_at);
          false
        }
      });
      if self.removed_times.len() >= MAX_REMOVED_ENTRIES {
        for &recorded_at in self.removed_times.values() {
          self.removed_evicted_until = self.removed_evicted_until.max(recorded_at);
        }
        self.removed_times.clear();
      }
    }
    self.removed_times.insert(norm, now);
  }

  pub(crate) fn was_removed_since(&self, norm: &InternedPath, start_time: u64) -> bool {
    start_time <= self.removed_evicted_until
      || self
        .removed_times
        .get(norm)
        .is_some_and(|&recorded_at| start_time <= recorded_at)
  }

  pub(crate) fn clear_file(&mut self, path: &InternedPath, clear: impl FnOnce(&mut FileRecord)) {
    if let Some(record) = self.files.get_mut(path) {
      clear(record);
      if record.is_empty() {
        self.files.remove(path);
      }
    }
  }

  pub(crate) fn record_reported_present(
    &mut self,
    path: &InternedPath,
    mtime: SystemTime,
    is_dir: bool,
  ) {
    let record = self.files.entry(path.clone()).or_default();
    record.reported = if is_dir {
      ReportedBaseline::Directory(Some(mtime))
    } else {
      ReportedBaseline::Present(mtime)
    };
    record.time = (!is_dir).then(|| FileTime::observed(mtime));
    self.removed_times.remove(path);
  }

  pub(crate) fn mark_reported_absent(&mut self, path: &InternedPath) {
    let record = self.files.entry(path.clone()).or_default();
    record.time = None;
    record.reported = ReportedBaseline::Absent;
  }

  pub(crate) fn is_aged_duplicate(
    &self,
    path: &InternedPath,
    mtime: SystemTime,
    is_dir: bool,
    appeared: bool,
    has_file_sub: bool,
  ) -> bool {
    let mtime_ms = mtime_to_millis(mtime);
    let accuracy = crate::time::mtime_accuracy(mtime);
    let aged = mtime_ms.saturating_add(accuracy) < current_time();
    if !aged {
      return false;
    }
    let Some(rec) = self.files.get(path) else {
      return false;
    };
    let present = if is_dir {
      ReportedBaseline::Directory(Some(mtime))
    } else {
      ReportedBaseline::Present(mtime)
    };
    let scanned_match =
      !is_dir && !(appeared && !has_file_sub) && rec.time.is_some_and(|t| t.mtime == mtime);
    rec.reported == present
      || (is_dir && rec.reported == ReportedBaseline::Present(mtime))
      || scanned_match
  }

  /// Recomputes `watch_depth` & `nested_watching` after a `SelfDir` subscription is added or removed.
  pub(crate) fn recompute_nesting_state(
    &mut self,
    subs: &SlotMap<SubId, Subscription>,
  ) -> Option<NestingTransition> {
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
      return None;
    }
    let was_descending = self.descends();
    self.watch_depth = next_depth;

    if next_depth < 0 {
      self.nested_watching = false;
      let mut close_subs = Vec::new();
      for (_, binding) in self.symlink_file_targets.drain() {
        if let FileLinkTarget::Watched { sub, .. } = binding.target {
          close_subs.push(sub);
        }
      }
      Some(NestingTransition::StopAll { close_subs })
    } else if !self.nested_watching {
      self.nested_watching = true;
      if self.descends() {
        Some(NestingTransition::StartDescending)
      } else {
        None
      }
    } else if next_depth == 0 {
      Some(NestingTransition::StopDescending)
    } else if !was_descending && self.descends() {
      Some(NestingTransition::StartDescending)
    } else {
      None
    }
  }
}

pub(crate) enum NestingTransition {
  StopAll { close_subs: Vec<SubId> },
  StopDescending,
  StartDescending,
}

impl WatcherEngine {
  pub(crate) fn recompute_dir_nesting(&mut self, dir_id: DirId, close_stack: &mut Vec<SubId>) {
    let Some(transition) = self
      .dirs
      .get_mut(dir_id)
      .and_then(|dw| dw.recompute_nesting_state(&self.subs))
    else {
      return;
    };
    self.apply_nesting_transition(dir_id, transition, close_stack);
  }

  pub(crate) fn apply_nesting_transition(
    &mut self,
    dir_id: DirId,
    transition: NestingTransition,
    close_stack: &mut Vec<SubId>,
  ) {
    match transition {
      NestingTransition::StopAll { close_subs } => {
        self.stop_descending(dir_id, close_stack);
        close_stack.extend(close_subs);
      }
      NestingTransition::StopDescending => {
        self.stop_descending(dir_id, close_stack);
      }
      NestingTransition::StartDescending => {
        let should_rescan = self.dirs.get(dir_id).is_some_and(|dw| {
          (self.follow_symlinks || dw.has_parent_guard_sub(&self.subs))
            && !dw.scan.is_initial()
            && !dw.scan.is_scanning()
        });
        self.start_descending(dir_id);
        if should_rescan {
          self.schedule_scan(dir_id, ScanMode::Incremental);
        }
      }
    }
  }

  fn start_descending(&mut self, dir_id: DirId) {
    let Some((children, should_follow_known)) = self.dirs.get(dir_id).map(|dw| {
      let mut children = Vec::new();
      for (entry_path, state) in &dw.directories {
        let ChildDirState::KnownOnly { real_path } = state else {
          continue;
        };
        // While only files were watched, a directory may have become a symlink.
        // Let the parent rescan resolve its target and apply ignored rules first.
        if self.follow_symlinks
          && real_path.is_none()
          && !std::fs::symlink_metadata(os_dir_path(entry_path).as_ref()).is_ok_and(|m| m.is_dir())
        {
          continue;
        }
        children.push((entry_path.clone(), real_path.clone()));
      }
      let should_follow_known = self.follow_symlinks && !dw.scan.is_initial();
      (children, should_follow_known)
    }) else {
      return;
    };

    for (entry_path, real_path) in children {
      self.attach_nested_child(dir_id, entry_path, real_path, false);
    }
    if should_follow_known {
      self.follow_known_symlinks(dir_id);
    }
  }

  pub(crate) fn stop_descending(&mut self, dir_id: DirId, close_stack: &mut Vec<SubId>) {
    let Some((scope, scope_releases)) = self.dirs.get_mut(dir_id).map(|dw| {
      let mut scope_releases = Vec::new();
      for (entry_path, state) in &mut dw.directories {
        if let ChildDirState::Nested {
          sub,
          followed_real_path,
        } = state
        {
          close_stack.push(*sub);
          if dw.scope.is_some()
            && let Some(real_path) = followed_real_path.as_ref()
          {
            scope_releases.push((real_path.clone(), entry_path.clone()));
          }
          *state = ChildDirState::KnownOnly {
            real_path: followed_real_path.take(),
          };
        }
      }
      (dw.scope, scope_releases)
    }) else {
      return;
    };

    if let Some(scope) = scope {
      for (real_path, entry_path) in scope_releases {
        self.release_scope_target(scope, &real_path, dir_id, &entry_path);
      }
      if let Some(scope_obj) = self.scopes.get_mut(scope) {
        scope_obj.forget_waiting(dir_id, None);
      }
    }
  }
}
