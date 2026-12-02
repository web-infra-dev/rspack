use std::{
  borrow::Cow,
  path::Path,
  sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
  },
  time::SystemTime,
};

#[cfg(feature = "testing")]
use dashmap::mapref::one::Ref;
use dashmap::mapref::one::RefMut;
use rspack_paths::{InternedPath, InternedPathDashMap, InternedPathDashSet, InternedPathSet};
use rspack_util::fx_hash::FxHashMap;
use tokio::sync::Semaphore;

use crate::{
  TimeInfoEntries, TimeInfoEntry,
  directory_watcher::{DirectoryWatcher, WatcherSubKind},
  ignored::IgnoredMatcher,
  time::{FileRecord, FileTime, ReportedBaseline, disk_mtime, metadata_mtime, path_to_string},
};

const MAX_CONCURRENT_SCANS: usize = 16;

#[cfg(feature = "testing")]
#[derive(Clone, Default)]
pub struct DirectorySubscriptions {
  pub explicit: bool,
  pub parent: Option<InternedPath>,
}

#[cfg(feature = "testing")]
pub trait ContextLookup {
  fn subscriptions(&self, path: &InternedPath) -> DirectorySubscriptions;
  fn logical_directories(&self, path: &InternedPath) -> Vec<InternedPath> {
    vec![path.clone()]
  }
}

pub fn normalize_dir_path(path: &InternedPath) -> InternedPath {
  let bytes = path.as_os_str().as_encoded_bytes();
  #[cfg(not(unix))]
  return if matches!(bytes.last(), Some(b'/' | b'\\')) {
    InternedPath::from(path.as_path().components().collect::<std::path::PathBuf>())
  } else {
    path.clone()
  };
  #[cfg(unix)]
  {
    let has_trailing = bytes.last() == Some(&b'/') && bytes.len() > 1;
    let has_double = bytes.windows(2).any(|w| w == b"//");
    if !has_trailing && !has_double {
      return path.clone();
    }
    InternedPath::from(path.as_path().components().collect::<std::path::PathBuf>())
  }
}

pub(crate) fn os_dir_path(path: &Path) -> Cow<'_, Path> {
  #[cfg(windows)]
  return Cow::Owned(path.components().collect());
  #[cfg(not(windows))]
  Cow::Borrowed(path)
}

/// Owns the graph of per-directory `DirectoryWatcher` instances keyed by
/// normalized directory path.
///
/// Lock-order invariant: never hold two `DashMap` shard guards on `directories`
/// simultaneously, and never hold a shard guard across an `.await` point.
pub struct WatcherManager {
  pub directories: Arc<InternedPathDashMap<DirectoryWatcher>>,
  ancestor_dw_counts: InternedPathDashMap<usize>,
  pub(crate) absent_dws: InternedPathDashSet,
  pub(crate) ignored: Arc<IgnoredMatcher>,
  pub(crate) follow_symlinks: bool,
  pub(crate) scan_semaphore: Arc<Semaphore>,
  pub(crate) closed: Arc<AtomicBool>,
  #[cfg(feature = "testing")]
  pub(crate) target_scan_gate:
    std::sync::Mutex<Option<(InternedPath, Arc<crate::testing::TargetScanGate>)>>,
}

impl Default for WatcherManager {
  fn default() -> Self {
    Self::new(Arc::new(IgnoredMatcher::None), false)
  }
}

impl WatcherManager {
  pub(crate) fn new(ignored: Arc<IgnoredMatcher>, follow_symlinks: bool) -> Self {
    Self {
      directories: Arc::new(InternedPathDashMap::default()),
      ancestor_dw_counts: InternedPathDashMap::default(),
      absent_dws: InternedPathDashSet::default(),
      ignored,
      follow_symlinks,
      scan_semaphore: Arc::new(Semaphore::new(MAX_CONCURRENT_SCANS)),
      closed: Arc::new(AtomicBool::new(false)),
      #[cfg(feature = "testing")]
      target_scan_gate: std::sync::Mutex::new(None),
    }
  }

  #[cfg(feature = "testing")]
  pub(crate) fn with_follow_symlinks(mut self, follow_symlinks: bool) -> Self {
    self.follow_symlinks = follow_symlinks;
    self
  }

  pub(crate) fn is_closed(&self) -> bool {
    self.closed.load(Ordering::Acquire)
  }

  #[cfg(feature = "testing")]
  pub(crate) fn arm_target_scan_gate(
    &self,
    dir: &InternedPath,
    gate: Arc<crate::testing::TargetScanGate>,
  ) {
    let norm = normalize_dir_path(dir);
    *self.target_scan_gate.lock().expect("target scan gate lock") = Some((norm, gate));
  }

  #[cfg(feature = "testing")]
  pub(crate) async fn wait_target_scan_gate_before_commit(&self, norm: &InternedPath) {
    let gate = self
      .target_scan_gate
      .lock()
      .expect("target scan gate lock")
      .as_ref()
      .and_then(|(target_dir, gate)| (target_dir == norm).then(|| Arc::clone(gate)));
    if let Some(gate) = gate {
      gate.notify_entered_and_wait().await;
    }
  }

  #[cfg(feature = "testing")]
  pub(crate) fn finish_target_scan_gate(&self, norm: &InternedPath) {
    let gate = {
      let mut guard = self.target_scan_gate.lock().expect("target scan gate lock");
      if guard
        .as_ref()
        .is_some_and(|(target_dir, _)| target_dir == norm)
      {
        guard.take().map(|(_, gate)| gate)
      } else {
        None
      }
    };
    if let Some(gate) = gate {
      gate.mark_finished();
    }
  }

  pub(crate) fn close(&self) {
    self.closed.store(true, Ordering::Release);
    let keys: Vec<_> = self
      .directories
      .iter()
      .map(|entry| entry.key().clone())
      .collect();
    for key in keys {
      if let Some(mut dw) = self.directories.get_mut(&key) {
        dw.cancel_scan();
      }
    }
  }

  pub(crate) async fn is_ignored_path(&self, path: &Path) -> bool {
    self.ignored.is_ignored(&path.to_string_lossy()).await
  }

  pub(crate) fn has_descendant_dw(&self, norm: &InternedPath) -> bool {
    self.ancestor_dw_counts.contains_key(norm)
  }

  fn record_ancestor_dw_insert(&self, norm: &InternedPath) {
    for ancestor in norm.ancestors().skip(1) {
      let key = normalize_dir_path(&InternedPath::from(ancestor));
      *self.ancestor_dw_counts.entry(key).or_insert(0) += 1;
    }
  }

  fn record_ancestor_dw_remove(&self, norm: &InternedPath) {
    for ancestor in norm.ancestors().skip(1) {
      let key = normalize_dir_path(&InternedPath::from(ancestor));
      self.ancestor_dw_counts.remove_if_mut(&key, |_, count| {
        *count = count.saturating_sub(1);
        *count == 0
      });
    }
  }

  pub(crate) fn watcher_mut(
    &self,
    norm: &InternedPath,
  ) -> RefMut<'_, InternedPath, DirectoryWatcher> {
    let mut inserted = false;
    let guard = self.directories.entry(norm.clone()).or_insert_with(|| {
      inserted = true;
      DirectoryWatcher::new(norm.clone())
    });
    if inserted {
      self.record_ancestor_dw_insert(norm);
    }
    guard
  }

  #[cfg(feature = "testing")]
  pub fn get(&self, path: &InternedPath) -> Option<Ref<'_, InternedPath, DirectoryWatcher>> {
    self.directories.get(&normalize_dir_path(path))
  }

  #[inline(never)]
  fn mutate_and_prune(
    &self,
    key: &InternedPath,
    update: &mut dyn FnMut(&mut DirectoryWatcher) -> bool,
  ) {
    if self
      .directories
      .remove_if_mut(key, |_, dw| update(dw))
      .is_some()
    {
      self.record_ancestor_dw_remove(key);
    }
  }

  pub(crate) fn update_watcher(
    &self,
    path: &InternedPath,
    mut update: impl FnMut(&mut DirectoryWatcher),
  ) {
    let norm = normalize_dir_path(path);
    self.mutate_and_prune(&norm, &mut |watcher| {
      update(watcher);
      watcher.is_unused()
    });
  }

  pub fn watch_file(
    &self,
    path: &InternedPath,
    kind: WatcherSubKind,
    start_time: u64,
  ) -> Option<InternedPath> {
    let dir = DirectoryWatcher::owner(path)?;
    self
      .watcher_mut(&dir)
      .add_subscription(path, kind, path, start_time);
    Some(dir)
  }

  /// Remove a single file or missing subscription with zero JS `ignored` calls
  /// and zero filesystem syscalls.
  pub fn unwatch_file(&self, path: &InternedPath, kind: WatcherSubKind) {
    let Some(dir) = DirectoryWatcher::owner(path) else {
      return;
    };
    let mut detach_parent = false;
    self.mutate_and_prune(&dir, &mut |dw| {
      dw.remove_subscription(path, kind, path);
      if !dw.has_file_or_missing_sub(path) {
        if !dw.context_files.contains(path) && !dw.parent_watch_targets.contains(path) {
          dw.files.remove(path);
        } else {
          dw.clear_file(path, FileRecord::clear_absent);
        }
      }
      reset_if_unowned(dw, &mut detach_parent)
    });
    if detach_parent {
      self.absent_dws.remove(&dir);
      self.detach_parent_watch(&dir);
    }
  }

  pub fn watch_directory(&self, dir: &InternedPath, start_time: u64) -> InternedPath {
    let norm = normalize_dir_path(dir);
    let os_path = os_dir_path(&norm);
    let lstat = std::fs::symlink_metadata(&os_path).ok();
    let is_symlink = lstat
      .as_ref()
      .is_some_and(|meta| meta.file_type().is_symlink());
    let is_dir = if is_symlink {
      os_path.is_dir()
    } else {
      lstat.as_ref().is_some_and(|meta| meta.is_dir())
    };

    {
      let mut dw = self.watcher_mut(&norm);
      dw.add_subscription(&norm, WatcherSubKind::Directory, dir, start_time);
      dw.set_nested_watching(true);
      dw.exists_on_disk = is_dir;
    }

    if is_dir {
      self.absent_dws.remove(&norm);
      if is_symlink && let Some(parent) = DirectoryWatcher::owner(&norm) {
        {
          let mut parent_dw = self.watcher_mut(&parent);
          parent_dw.parent_watch_targets.insert(norm.clone());
          if let Some(mtime) = lstat.as_ref().and_then(metadata_mtime) {
            parent_dw.set_file_time(&norm, mtime, true, true);
          }
        }
        if let Some(mut dw) = self.directories.get_mut(&norm) {
          dw.watching_parent = true;
        }
      }
    } else {
      self.absent_dws.insert(norm.clone());
    }

    norm
  }

  #[cfg(feature = "testing")]
  pub fn unwatch_directory(&self, dir: &InternedPath) {
    self.unwatch_directory_inner(dir, false);
  }

  /// Unwatch an explicit directory. When `defer_prune` is true (during a
  /// `watch()` batch that also adds directories), a zero-owner DW with a
  /// non-zero `last_watch_event` is kept alive until `prune_deferred` runs
  /// after newly added parent contexts finish scanning so expanding from a
  /// child context to a parent context preserves observed removal `safe_time`.
  pub(crate) fn unwatch_directory_inner(
    &self,
    dir: &InternedPath,
    defer_prune: bool,
  ) -> Option<InternedPath> {
    let norm = normalize_dir_path(dir);
    let mut removed_subdirs = Vec::new();
    let mut detach_parent = false;
    let mut deferred = None;
    let mut still_parent_owned = false;

    self.mutate_and_prune(&norm, &mut |dw| {
      dw.remove_subscription(&norm, WatcherSubKind::Directory, dir);
      if !dw.has_explicit_directory_sub() {
        self.absent_dws.remove(&norm);
      }
      if !dw.is_active_directory() {
        dw.set_nested_watching(false);
        dw.cancel_scan();
        removed_subdirs = dw.clear_context_only_records();
        detach_parent = std::mem::take(&mut dw.watching_parent);
        if !dw.has_any_owner() {
          if defer_prune && dw.last_watch_event > 0 {
            deferred = Some(norm.clone());
            false
          } else {
            dw.last_watch_event = 0;
            true
          }
        } else {
          false
        }
      } else {
        still_parent_owned = !dw.has_explicit_directory_sub() && dw.parent_context.is_some();
        false
      }
    });

    if still_parent_owned && !os_dir_path(&norm).is_dir() {
      self.handle_directory_removed(&norm);
    }

    if detach_parent {
      self.detach_parent_watch(&norm);
    }
    if !removed_subdirs.is_empty() {
      self.unsubscribe_parents(removed_subdirs);
    }
    deferred
  }

  pub(crate) fn prune_deferred(&self, candidates: Vec<InternedPath>) {
    for norm in candidates {
      let mut detach_parent = false;
      self.mutate_and_prune(&norm, &mut |dw| reset_if_unowned(dw, &mut detach_parent));
      if detach_parent {
        self.detach_parent_watch(&norm);
      }
    }
  }

  pub(crate) fn detach_parent_watch(&self, child: &InternedPath) {
    let Some(parent) = DirectoryWatcher::owner(child) else {
      return;
    };
    let mut parent_detach = false;
    self.mutate_and_prune(&parent, &mut |dw| {
      dw.parent_watch_targets.remove(child);
      if !dw.has_file_or_missing_sub(child) && !dw.context_files.contains(child) {
        dw.files.remove(child);
      }
      reset_if_unowned(dw, &mut parent_detach)
    });
    if parent_detach {
      self.detach_parent_watch(&parent);
    }
  }

  pub(crate) fn unsubscribe_parents(&self, initial_dirs: Vec<InternedPath>) {
    let mut stack = initial_dirs;
    while let Some(dir) = stack.pop() {
      let norm = normalize_dir_path(&dir);
      let mut detach_parent = false;
      self.mutate_and_prune(&norm, &mut |dw| {
        dw.parent_context = None;
        if !dw.has_explicit_directory_sub() {
          dw.set_nested_watching(false);
          dw.cancel_scan();
          let subdirs = dw.clear_context_only_records();
          stack.extend(subdirs);
          if !dw.has_any_owner() {
            dw.last_watch_event = 0;
            detach_parent = std::mem::take(&mut dw.watching_parent);
            true
          } else {
            false
          }
        } else {
          false
        }
      });
      if detach_parent {
        self.detach_parent_watch(&norm);
      }
    }
  }

  pub(crate) fn handle_directory_removed(&self, root: &InternedPath) {
    let root_norm = normalize_dir_path(root);
    if let Some(parent) = DirectoryWatcher::owner(&root_norm) {
      self.update_watcher(&parent, |dw| {
        if dw.directories.remove(&root_norm) {
          dw.directory_safe_times.remove(&root_norm);
        }
      });
    }

    let mut stack = vec![root_norm];
    while let Some(dir) = stack.pop() {
      let mut detach_parent = false;
      self.mutate_and_prune(&dir, &mut |dw| {
        let subdirs = dw.on_directory_removed();
        stack.extend(subdirs);
        dw.parent_context = None;
        if dw.has_explicit_directory_sub() {
          self.absent_dws.insert(dir.clone());
          false
        } else {
          dw.set_nested_watching(false);
          self.absent_dws.remove(&dir);
          if !dw.has_any_owner() {
            detach_parent = std::mem::take(&mut dw.watching_parent);
            true
          } else {
            false
          }
        }
      });
      if detach_parent {
        self.detach_parent_watch(&dir);
      }
    }
  }

  pub(crate) fn record_directory(
    &self,
    dir: &InternedPath,
    birthtime: SystemTime,
    mtime: Option<SystemTime>,
    initial: bool,
  ) -> bool {
    if self.is_closed() {
      return false;
    }
    let norm = normalize_dir_path(dir);
    let Some(parent) = DirectoryWatcher::owner(&norm) else {
      return false;
    };
    let added = {
      let Some(mut parent_dw) = self.directories.get_mut(&parent) else {
        return false;
      };
      if !parent_dw.nested_watching {
        return false;
      }
      let added = parent_dw.set_directory(&norm, birthtime, mtime, initial);
      parent_dw.record_live_update(&norm);
      added
    };
    if self.is_closed() {
      return false;
    }
    {
      let mut child = self.watcher_mut(&norm);
      child.parent_context = Some(parent.clone());
      child.exists_on_disk = true;
      child.set_nested_watching(true);
    }
    let parent_still_valid = !self.is_closed()
      && self
        .directories
        .get(&parent)
        .is_some_and(|dw| dw.nested_watching && dw.directories.contains(&norm));
    if !parent_still_valid {
      self.unsubscribe_parents(vec![norm]);
      return false;
    }
    self.absent_dws.remove(&norm);
    added
  }

  pub(crate) fn set_file_time_if_absent(&self, path: &InternedPath, mtime: SystemTime) {
    let owner = DirectoryWatcher::owner_or_self(path);
    let mut dw = self.watcher_mut(&owner);
    let record = dw.files.entry(path.clone()).or_default();
    if !matches!(record.reported, ReportedBaseline::Present(_)) {
      record.reported = ReportedBaseline::Present(mtime);
    }
    record.time.get_or_insert_with(|| FileTime::initial(mtime));
  }

  pub(crate) fn active_nested_directories(&self) -> Vec<InternedPath> {
    self
      .directories
      .iter()
      .filter(|entry| {
        entry.nested_watching && entry.exists_on_disk && !entry.has_explicit_directory_sub()
      })
      .map(|entry| entry.key().clone())
      .collect()
  }

  pub(crate) fn total_file_records(&self) -> usize {
    self.directories.iter().map(|entry| entry.files.len()).sum()
  }

  #[cfg(feature = "testing")]
  pub(crate) fn total_context_members(&self) -> usize {
    self
      .directories
      .iter()
      .map(|entry| entry.context_files.len() + entry.directories.len())
      .sum()
  }

  /// Watchpack-aligned single-pass time-info snapshot over `DirectoryWatcher`
  /// instances. Acquires each shard once without nesting locks or performing
  /// per-file parent lookups.
  pub fn collect_time_info_entries(&self) -> (TimeInfoEntries, TimeInfoEntries) {
    struct DirSummary {
      norm: InternedPath,
      logical_dirs: Vec<InternedPath>,
      exists_on_disk: bool,
      safe_time: u64,
    }

    let dir_count = self.directories.len();
    let mut file_timestamps = TimeInfoEntries::with_capacity(dir_count * 4);
    let mut dir_summaries: FxHashMap<InternedPath, DirSummary> =
      FxHashMap::with_capacity_and_hasher(dir_count, Default::default());
    let mut dw_safe_times: Vec<(InternedPath, u64)> = Vec::with_capacity(dir_count);
    let mut present_files: InternedPathSet = InternedPathSet::default();
    let mut missing_dir_entries: Vec<InternedPath> = Vec::new();
    let has_absent = !self.absent_dws.is_empty();

    for entry in self.directories.iter() {
      let dw = entry.value();
      let mut local_safe_time = dw.last_watch_event;
      for &removed_at in dw.removed_times.values() {
        local_safe_time = local_safe_time.max(removed_at);
      }

      // 1. Direct watched files & missing targets in this directory.
      for (path, subs) in &dw.watchers {
        if path == &dw.path {
          continue;
        }
        let has_file = subs.iter().any(|s| s.kind == WatcherSubKind::File);
        let has_missing = subs.iter().any(|s| s.kind == WatcherSubKind::Missing);
        if !has_file && !has_missing {
          continue;
        }
        let record = dw.files.get(path);
        let info = match record {
          Some(rec) if matches!(rec.reported, ReportedBaseline::Directory(_)) => {
            if has_absent {
              present_files.insert(path.clone());
            }
            missing_dir_entries.push(path.clone());
            continue;
          }
          Some(rec) if rec.time.is_some() => {
            let ft = rec.time.expect("checked is_some").narrowed();
            local_safe_time = local_safe_time.max(ft.safe_time);
            if has_absent {
              present_files.insert(path.clone());
            }
            ft.to_time_info_entry()
          }
          Some(rec) if rec.reported == ReportedBaseline::Absent => TimeInfoEntry::Null,
          _ if has_missing && !has_file => TimeInfoEntry::Null,
          _ => disk_mtime(path)
            .map(FileTime::initial)
            .map_or(TimeInfoEntry::Null, |ft| {
              local_safe_time = local_safe_time.max(ft.safe_time);
              if has_absent {
                present_files.insert(path.clone());
              }
              ft.to_time_info_entry()
            }),
        };
        file_timestamps.push((path_to_string(path.as_path()), info));
      }

      // 2. Context-discovered files not already emitted via `dw.watchers`.
      for path in &dw.context_files {
        if dw.has_file_or_missing_sub(path) {
          continue;
        }
        if let Some(ft) = dw.files.get(path).and_then(|rec| rec.time) {
          let ft = ft.narrowed();
          local_safe_time = local_safe_time.max(ft.safe_time);
          if has_absent {
            present_files.insert(path.clone());
          }
          file_timestamps.push((path_to_string(path.as_path()), ft.to_time_info_entry()));
        }
      }

      // 3. Symlink directory entries owned by this parent DW for explicit directory symlinks.
      for path in &dw.parent_watch_targets {
        if dw.has_file_or_missing_sub(path) || dw.context_files.contains(path) {
          continue;
        }
        if let Some(ft) = dw.files.get(path).and_then(|rec| rec.time) {
          let ft = ft.narrowed();
          local_safe_time = local_safe_time.max(ft.safe_time);
          if has_absent {
            present_files.insert(path.clone());
          }
          file_timestamps.push((path_to_string(path.as_path()), ft.to_time_info_entry()));
        }
      }

      if local_safe_time > 0 {
        dw_safe_times.push((dw.path.clone(), local_safe_time));
      }

      if dw.is_active_directory() {
        let mut logical_dirs = dw.logical_directories();
        if (dw.parent_context.is_some() || logical_dirs.is_empty())
          && !logical_dirs.contains(&dw.path)
        {
          logical_dirs.push(dw.path.clone());
        }
        dir_summaries.insert(
          dw.path.clone(),
          DirSummary {
            norm: dw.path.clone(),
            logical_dirs,
            exists_on_disk: dw.exists_on_disk,
            safe_time: local_safe_time,
          },
        );
      }
    }

    // Emit ExistenceOnlyTimeEntry for watched missing directories that are not active DWs.
    for path in missing_dir_entries {
      let norm = normalize_dir_path(&path);
      if !dir_summaries.contains_key(&norm) {
        file_timestamps.push((
          path_to_string(path.as_path()),
          TimeInfoEntry::ExistenceOnlyTimeEntry,
        ));
      }
    }

    // Propagate each DW's safe_time up to existing ancestor directories in O(#DWs).
    for (dw_path, safe_time) in dw_safe_times {
      for ancestor in dw_path.ancestors() {
        let norm = normalize_dir_path(&InternedPath::from(ancestor));
        if let Some(summary) = dir_summaries.get_mut(&norm)
          && summary.exists_on_disk
        {
          summary.safe_time = summary.safe_time.max(safe_time);
        }
      }
    }

    let mut directory_timestamps = TimeInfoEntries::with_capacity(dir_summaries.len());
    for summary in dir_summaries.into_values() {
      for logical in summary.logical_dirs {
        let name = path_to_string(logical.as_path());
        if summary.exists_on_disk {
          file_timestamps.push((name.clone(), TimeInfoEntry::ExistenceOnlyTimeEntry));
          directory_timestamps.push((
            name,
            TimeInfoEntry::OnlySafeTimeEntry {
              safe_time: summary.safe_time,
            },
          ));
        } else {
          // Never shadow a present file sharing the path of an absent/file-backed context (#68).
          if !present_files.contains(&summary.norm) {
            file_timestamps.push((name.clone(), TimeInfoEntry::Null));
          }
          directory_timestamps.push((name, TimeInfoEntry::Null));
        }
      }
    }

    (file_timestamps, directory_timestamps)
  }
}

fn reset_if_unowned(dw: &mut DirectoryWatcher, detach_parent: &mut bool) -> bool {
  if !dw.has_any_owner() {
    dw.files.clear();
    dw.context_files.clear();
    dw.directories.clear();
    dw.directory_safe_times.clear();
    dw.removed_times.clear();
    dw.last_watch_event = 0;
    dw.cancel_scan();
    *detach_parent = std::mem::take(&mut dw.watching_parent);
    true
  } else {
    false
  }
}

#[cfg(feature = "testing")]
impl ContextLookup for WatcherManager {
  fn subscriptions(&self, path: &InternedPath) -> DirectorySubscriptions {
    self
      .get(path)
      .map_or_else(Default::default, |watcher| DirectorySubscriptions {
        explicit: watcher.has_explicit_directory_sub(),
        parent: watcher.parent_context.clone(),
      })
  }

  fn logical_directories(&self, path: &InternedPath) -> Vec<InternedPath> {
    self
      .get(path)
      .map_or_else(Vec::new, |watcher| watcher.logical_directories())
  }
}
