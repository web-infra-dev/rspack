mod tracker;
mod update;

use std::{
  collections::hash_map::Entry,
  sync::{Arc, Mutex, MutexGuard, RwLock},
  time::SystemTime,
};

use rspack_error::Result;
use rspack_paths::InternedPath;
use rspack_util::{fx_hash::FxHashMap, time::system_time_to_millis};
use tracker::SubscriptionTracker;
pub(crate) use tracker::SubscriptionView;
use update::UpdateBatch;

use crate::{
  FsEventKind,
  directory_watcher::WatcherSubKind,
  paths::{LogicalPath, LogicalPathMap, TargetPath, TargetRef},
  watcher_manager::{WatcherManager, normalize_dir_path},
};

/// Logical entry subscription kind (`files` vs `missing`), excluding internal
/// `DirectoryHop` targets which are owned by directory resolutions.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LogicalEntryKind {
  File,
  Missing,
}

impl LogicalEntryKind {
  fn as_watcher_kind(self) -> WatcherSubKind {
    match self {
      Self::File => WatcherSubKind::File,
      Self::Missing => WatcherSubKind::Missing,
    }
  }
}

#[derive(Clone, PartialEq, Eq)]
enum FileResolution {
  Direct,
  Targets(Arc<[TargetPath]>),
}

impl FileResolution {
  fn for_each_target<'a>(&'a self, logical: &'a LogicalPath, mut f: impl FnMut(TargetRef<'a>)) {
    match self {
      Self::Direct => f(logical.as_direct_target()),
      Self::Targets(targets) => {
        for target in targets.iter() {
          f(target.as_ref());
        }
      }
    }
  }

  fn for_each_hop<'a>(&'a self, logical: &'a LogicalPath, mut f: impl FnMut(&'a InternedPath)) {
    if let Self::Targets(targets) = self {
      for hop in targets.iter().skip(1) {
        f(hop.as_interned());
      }
      // In a symlink loop (`a -> b -> a`), `targets[0]` is itself the logical symlink.
      if targets.len() > 1 && targets[0].same_spelling_as(logical) {
        f(targets[0].as_interned());
      }
    }
  }

  fn contains_normalized_target(&self, logical: &LogicalPath, norm: &InternedPath) -> bool {
    let mut found = false;
    self.for_each_target(logical, |target| {
      if normalize_dir_path(target.as_interned()) == *norm {
        found = true;
      }
    });
    found
  }
}

#[derive(Clone, PartialEq, Eq)]
enum DirResolution {
  /// Unaliased directory where the logical path itself is the sole target and there are no hops.
  Direct,
  /// Symlink-resolved or target-filtered directory with an optional target and shared hops slice.
  Resolved {
    target: Option<TargetPath>,
    hops: Arc<[TargetPath]>,
  },
}

impl DirResolution {
  fn target<'a>(&'a self, logical: &'a LogicalPath) -> Option<TargetRef<'a>> {
    match self {
      Self::Direct => Some(logical.as_direct_target()),
      Self::Resolved { target, .. } => target.as_ref().map(TargetPath::as_ref),
    }
  }

  fn hops(&self) -> &[TargetPath] {
    match self {
      Self::Direct => &[],
      Self::Resolved { hops, .. } => hops,
    }
  }

  fn contains_normalized_hop(&self, norm: &InternedPath) -> bool {
    self
      .hops()
      .iter()
      .any(|hop| normalize_dir_path(hop.as_interned()) == *norm)
  }
}

struct AffectedSymlinkSubscriptions {
  entries: Vec<(LogicalEntryKind, LogicalPath, FileResolution)>,
  directories: Vec<(LogicalPath, DirResolution)>,
}

impl AffectedSymlinkSubscriptions {
  fn is_empty(&self) -> bool {
    self.entries.is_empty() && self.directories.is_empty()
  }
}

#[derive(Default)]
struct LogicalSubscriptions {
  files: LogicalPathMap<FileResolution>,
  directories: LogicalPathMap<DirResolution>,
  missing: LogicalPathMap<FileResolution>,
}

impl LogicalSubscriptions {
  fn entry_map(&self, kind: LogicalEntryKind) -> &LogicalPathMap<FileResolution> {
    match kind {
      LogicalEntryKind::File => &self.files,
      LogicalEntryKind::Missing => &self.missing,
    }
  }

  fn entry_map_mut(&mut self, kind: LogicalEntryKind) -> &mut LogicalPathMap<FileResolution> {
    match kind {
      LogicalEntryKind::File => &mut self.files,
      LogicalEntryKind::Missing => &mut self.missing,
    }
  }

  fn len(&self) -> usize {
    self.files.len() + self.directories.len() + self.missing.len()
  }

  fn contains_entry(&self, kind: LogicalEntryKind, path: &LogicalPath) -> bool {
    self.entry_map(kind).contains_key(path)
  }

  fn insert_entry(
    &mut self,
    kind: LogicalEntryKind,
    path: LogicalPath,
    resolution: FileResolution,
  ) -> bool {
    match self.entry_map_mut(kind).entry(path) {
      Entry::Vacant(slot) => {
        slot.insert(resolution);
        true
      }
      Entry::Occupied(_) => false,
    }
  }

  fn remove_entry(&mut self, kind: LogicalEntryKind, path: &LogicalPath) -> Option<FileResolution> {
    self.entry_map_mut(kind).remove(path)
  }

  fn contains_directory(&self, path: &LogicalPath) -> bool {
    self.directories.contains_key(path)
  }

  fn insert_directory(&mut self, path: LogicalPath, resolution: DirResolution) -> bool {
    match self.directories.entry(path) {
      Entry::Vacant(slot) => {
        slot.insert(resolution);
        true
      }
      Entry::Occupied(_) => false,
    }
  }

  fn remove_directory(&mut self, path: &LogicalPath) -> Option<DirResolution> {
    self.directories.remove(path)
  }

  fn replace_entry(
    &mut self,
    kind: LogicalEntryKind,
    path: &LogicalPath,
    expected: &FileResolution,
    replacement: FileResolution,
  ) -> bool {
    let Some(slot) = self.entry_map_mut(kind).get_mut(path) else {
      return false;
    };
    if slot != expected {
      return false;
    }
    *slot = replacement;
    true
  }

  fn replace_directory(
    &mut self,
    path: &LogicalPath,
    expected: &DirResolution,
    replacement: DirResolution,
  ) -> bool {
    let Some(slot) = self.directories.get_mut(path) else {
      return false;
    };
    if slot != expected {
      return false;
    }
    *slot = replacement;
    true
  }

  fn has_logical_at_or_below(&self, changed_norm: &InternedPath) -> bool {
    for kind in [LogicalEntryKind::File, LogicalEntryKind::Missing] {
      if self
        .entry_map(kind)
        .keys()
        .any(|logical| path_matches_or_below(&logical.normalized_dir(), changed_norm))
      {
        return true;
      }
    }
    self
      .directories
      .keys()
      .any(|logical| path_matches_or_below(&logical.normalized_dir(), changed_norm))
  }

  fn resolve_event_target(&self, path: &InternedPath) -> Option<InternedPath> {
    let logical = LogicalPath::new(path.clone());
    for kind in [LogicalEntryKind::File, LogicalEntryKind::Missing] {
      if let Some(res) = self.entry_map(kind).get(&logical) {
        return Some(match res {
          FileResolution::Direct => path.clone(),
          FileResolution::Targets(targets) => targets
            .first()
            .map_or_else(|| path.clone(), |target| target.as_interned().clone()),
        });
      }
    }
    if let Some(res) = self.directories.get(&logical) {
      return Some(match res {
        DirResolution::Direct => path.clone(),
        DirResolution::Resolved { target, .. } => target
          .as_ref()
          .map_or_else(|| path.clone(), |target| target.as_interned().clone()),
      });
    }
    None
  }

  fn collect_affected_by_symlink_change(
    &self,
    changed_norm: &InternedPath,
  ) -> AffectedSymlinkSubscriptions {
    let mut entries = Vec::new();
    for kind in [LogicalEntryKind::File, LogicalEntryKind::Missing] {
      for (logical, res) in self.entry_map(kind) {
        let mut matches = path_matches_or_below(&logical.normalized_dir(), changed_norm);
        if !matches {
          res.for_each_hop(logical, |hop| {
            if path_matches_or_below(&normalize_dir_path(hop), changed_norm) {
              matches = true;
            }
          });
        }
        if matches {
          entries.push((kind, logical.clone(), res.clone()));
        }
      }
    }
    let mut directories = Vec::new();
    for (logical, res) in &self.directories {
      let mut matches = path_matches_or_below(&logical.normalized_dir(), changed_norm);
      if !matches {
        matches = res
          .hops()
          .iter()
          .any(|hop| path_matches_or_below(&normalize_dir_path(hop.as_interned()), changed_norm));
      }
      if matches {
        directories.push((logical.clone(), res.clone()));
      }
    }
    AffectedSymlinkSubscriptions {
      entries,
      directories,
    }
  }
}

fn path_matches_or_below(path: &InternedPath, ancestor: &InternedPath) -> bool {
  path == ancestor || path.starts_with(ancestor)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AttachEvent {
  pub(crate) dep: LogicalPath,
  pub(crate) raw: InternedPath,
  pub(crate) kind: FsEventKind,
}

pub(crate) struct SubscriptionDelta {
  #[cfg(feature = "testing")]
  pub(crate) added_files: Vec<LogicalPath>,
  #[cfg(feature = "testing")]
  pub(crate) added_directories: Vec<LogicalPath>,
  #[cfg(feature = "testing")]
  pub(crate) added_missing: Vec<LogicalPath>,
  pub(crate) dirs_to_scan: Vec<InternedPath>,
  pub(crate) attach_events: Vec<AttachEvent>,
  pub(crate) deferred_prune: Vec<InternedPath>,
}

/// Logical subscription state (files, directories, missing) and persisted
/// resolution chains backed by `WatcherManager`.
pub(crate) struct SubscriptionState {
  files: SubscriptionTracker,
  directories: SubscriptionTracker,
  missing: SubscriptionTracker,
  logical: Mutex<LogicalSubscriptions>,
  top_level_hops: RwLock<FxHashMap<InternedPath, usize>>,
  pub(crate) manager: Arc<WatcherManager>,
}

impl Default for SubscriptionState {
  fn default() -> Self {
    Self::new(Arc::new(WatcherManager::default()))
  }
}

impl SubscriptionState {
  pub(crate) fn new(manager: Arc<WatcherManager>) -> Self {
    Self {
      files: SubscriptionTracker::default(),
      directories: SubscriptionTracker::default(),
      missing: SubscriptionTracker::default(),
      logical: Mutex::new(LogicalSubscriptions::default()),
      top_level_hops: RwLock::new(FxHashMap::default()),
      manager,
    }
  }

  pub(crate) fn record_hops(&self, mut visit: impl FnMut(&mut dyn FnMut(&InternedPath))) {
    let mut hops = self
      .top_level_hops
      .write()
      .expect("top_level_hops poisoned");
    visit(&mut |path| {
      let key = normalize_dir_path(path);
      *hops.entry(key).or_insert(0) += 1;
    });
  }

  pub(crate) fn unrecord_hops(&self, mut visit: impl FnMut(&mut dyn FnMut(&InternedPath))) {
    let mut hops = self
      .top_level_hops
      .write()
      .expect("top_level_hops poisoned");
    visit(&mut |path| {
      let key = normalize_dir_path(path);
      if let Some(count) = hops.get_mut(&key) {
        *count = count.saturating_sub(1);
        if *count == 0 {
          hops.remove(&key);
        }
      }
    });
  }

  /// Resolves an externally injected logical event path (e.g. from
  /// `VirtualModulesPlugin`) to its watched physical target when
  /// `follow_symlinks` is enabled.
  pub(crate) fn resolve_injected_event_path(&self, path: &InternedPath) -> Option<InternedPath> {
    if !self.manager.follow_symlinks {
      return None;
    }
    if let Some(target) = self.lock_logical().resolve_event_target(path) {
      return (target != *path).then_some(target);
    }
    let resolved = crate::link_resolver::LinkResolver::default().resolve(path);
    resolved.first().filter(|target| **target != *path).cloned()
  }

  /// Fast-path check for whether a live filesystem event at `norm` may require
  /// re-resolving any top-level `files`/`directories`/`missing` subscription.
  pub(crate) fn needs_symlink_refresh(&self, norm: &InternedPath, is_symlink: bool) -> bool {
    {
      let hops = self.top_level_hops.read().expect("top_level_hops poisoned");
      if !hops.is_empty()
        && (hops.contains_key(norm) || hops.keys().any(|hop| hop.starts_with(norm)))
      {
        return true;
      }
    }
    is_symlink && self.lock_logical().has_logical_at_or_below(norm)
  }

  fn entry_tracker(&self, kind: LogicalEntryKind) -> &SubscriptionTracker {
    match kind {
      LogicalEntryKind::File => &self.files,
      LogicalEntryKind::Missing => &self.missing,
    }
  }

  fn watcher_tracker(&self, kind: WatcherSubKind) -> &SubscriptionTracker {
    match kind {
      WatcherSubKind::File | WatcherSubKind::DirectoryHop => &self.files,
      WatcherSubKind::Missing => &self.missing,
    }
  }

  fn lock_logical(&self) -> MutexGuard<'_, LogicalSubscriptions> {
    self.logical.lock().expect("logical lock poisoned")
  }

  pub(crate) fn reset(&self) {
    self.files.reset_deltas();
    self.directories.reset_deltas();
    self.missing.reset_deltas();
  }

  pub(crate) fn view(&self) -> SubscriptionView<'_> {
    SubscriptionView {
      files: &self.files,
      directories: &self.directories,
      missing: &self.missing,
      follow_symlinks: self.manager.follow_symlinks,
    }
  }

  pub(crate) fn index_sizes(&self) -> (usize, usize) {
    let logical_count = self.lock_logical().len();
    (
      self
        .manager
        .directories
        .iter()
        .map(|entry| entry.files.len())
        .sum(),
      logical_count,
    )
  }

  #[cfg(feature = "testing")]
  pub(crate) fn context_index_len(&self) -> usize {
    self
      .manager
      .directories
      .iter()
      .map(|entry| entry.context_files.len() + entry.directory_safe_times.len())
      .sum()
  }

  /// Apply incremental subscription diff to `WatcherManager`.
  ///
  /// - Removals run with zero JS `ignored` calls and zero filesystem syscalls.
  /// - Additions register each accepted path into its `DirectoryWatcher`
  ///   immediately after its `ignored` check completes, so mid-batch snapshots
  ///   and live events see already-registered files immediately.
  #[inline(never)]
  pub(crate) async fn update_with_start_time(
    &self,
    files: (Vec<InternedPath>, Vec<InternedPath>),
    directories: (Vec<InternedPath>, Vec<InternedPath>),
    missing: (Vec<InternedPath>, Vec<InternedPath>),
    start_time: SystemTime,
  ) -> Result<SubscriptionDelta> {
    let batch = UpdateBatch::new(self, system_time_to_millis(start_time));
    Ok(batch.apply(files, directories, missing).await)
  }

  /// Incrementally re-resolves top-level explicit subscriptions whose symlink
  /// hops or logical prefixes were affected by a live filesystem change at
  /// `changed_path`, rebinding added targets and pruning stale ones.
  #[inline(never)]
  pub(crate) async fn refresh_symlinks_for_path(
    &self,
    changed_path: &InternedPath,
    start_time: SystemTime,
  ) -> Option<SubscriptionDelta> {
    if !self.manager.follow_symlinks {
      return None;
    }
    let batch = UpdateBatch::new(self, system_time_to_millis(start_time));
    batch.refresh_for_path(changed_path).await
  }
}
