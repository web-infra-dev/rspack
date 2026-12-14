mod attach;
mod prune;
mod time_info;

use std::{
  borrow::Cow,
  sync::{
    Arc, RwLock,
    atomic::{AtomicBool, Ordering},
  },
};

pub(crate) use attach::SymlinkParentWatchMode;
use dashmap::mapref::one::{Ref, RefMut};
#[cfg(not(unix))]
use rspack_paths::Utf8PathBuf as PathBuf;
use rspack_paths::{
  InternedPath, InternedPathDashMap, InternedPathDashSet, InternedPathSet, Utf8Path as Path,
};
use rspack_util::fx_hash::FxHashMap;

#[cfg(feature = "testing")]
use crate::directory_watcher::WatcherSubKind;
use crate::{
  FsEventKind, TimeInfoEntries,
  directory_watcher::DirectoryWatcher,
  ignored::IgnoredMatcher,
  paths::{LogicalPath, TargetRef},
  router::{ForwardParents, SmallVisited, SubscriptionRouter},
};

#[cfg(feature = "testing")]
pub trait ContextLookup {
  fn logical_directories(&self, path: &InternedPath) -> Vec<InternedPath> {
    vec![path.clone()]
  }
}

pub fn normalize_dir_path(path: &InternedPath) -> InternedPath {
  let s = path.as_str();
  #[cfg(not(unix))]
  return if s.ends_with(['/', '\\']) {
    InternedPath::from(path.components().collect::<PathBuf>())
  } else {
    path.clone()
  };
  #[cfg(unix)]
  {
    if !s.ends_with('/') {
      return path.clone();
    }
    let trimmed = s.trim_end_matches('/');
    if trimmed.is_empty() {
      InternedPath::from("/")
    } else {
      InternedPath::from(trimmed)
    }
  }
}

pub(crate) fn os_dir_path(path: &Path) -> Cow<'_, Path> {
  #[cfg(windows)]
  return Cow::Owned(path.components().collect());
  #[cfg(not(windows))]
  Cow::Borrowed(path)
}

/// Walks ancestors of `path` (strictly above `path`) and returns the nearest
/// directory that currently exists on disk.
pub(crate) fn nearest_existing_dir(path: &InternedPath) -> Option<InternedPath> {
  for ancestor in path.ancestors().skip(1) {
    let norm = normalize_dir_path(&InternedPath::from(ancestor));
    if os_dir_path(&norm).is_dir() {
      return Some(norm);
    }
  }
  None
}

pub(crate) struct FileAttachOutcome {
  pub dir: InternedPath,
  pub needs_initial_scan: bool,
  pub event: Option<(InternedPath, FsEventKind)>,
}

pub(crate) struct DirAttachOutcome {
  pub norm: InternedPath,
  pub needs_initial_scan: bool,
  pub events: Vec<(InternedPath, FsEventKind)>,
  pub nested_subdirs: Vec<InternedPath>,
}

/// Owns the graph of per-directory `DirectoryWatcher` instances keyed by
/// normalized directory path.
///
/// Lock-order invariant: never hold two `DashMap` shard guards on `directories`
/// simultaneously, and never hold a shard guard across an `.await` point.
pub struct WatcherManager {
  pub directories: Arc<InternedPathDashMap<DirectoryWatcher>>,
  ancestor_dw_counts: RwLock<FxHashMap<InternedPath, usize>>,
  pub(crate) absent_dws: InternedPathDashSet,
  /// Unresolved (dangling) external context symlink targets -> active parent
  /// context directories waiting for the target (or a missing ancestor) to appear.
  pub(crate) dangling_symlinks: InternedPathDashMap<ForwardParents>,
  pub(crate) ignored: Arc<IgnoredMatcher>,
  pub(crate) follow_symlinks: bool,
  pub(crate) closed: Arc<AtomicBool>,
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
      ancestor_dw_counts: RwLock::new(FxHashMap::default()),
      absent_dws: InternedPathDashSet::default(),
      dangling_symlinks: InternedPathDashMap::default(),
      ignored,
      follow_symlinks,
      closed: Arc::new(AtomicBool::new(false)),
    }
  }

  fn record_ancestor_dw_insert(&self, norm: &InternedPath) {
    let mut counts = self
      .ancestor_dw_counts
      .write()
      .expect("ancestor_dw_counts poisoned");
    for ancestor in norm.ancestors().skip(1) {
      let key = normalize_dir_path(&InternedPath::from(ancestor));
      *counts.entry(key).or_insert(0) += 1;
    }
  }

  fn record_ancestor_dw_remove(&self, norm: &InternedPath) {
    let mut counts = self
      .ancestor_dw_counts
      .write()
      .expect("ancestor_dw_counts poisoned");
    for ancestor in norm.ancestors().skip(1) {
      let key = normalize_dir_path(&InternedPath::from(ancestor));
      if let Some(count) = counts.get_mut(&key) {
        *count = count.saturating_sub(1);
        if *count == 0 {
          counts.remove(&key);
        }
      }
    }
  }

  pub(crate) fn router(&self) -> SubscriptionRouter<'_> {
    SubscriptionRouter::new(self)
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

  pub fn get(&self, path: &InternedPath) -> Option<Ref<'_, InternedPath, DirectoryWatcher>> {
    self.directories.get(&normalize_dir_path(path))
  }

  #[inline(never)]
  pub(super) fn mutate_and_prune(
    &self,
    key: &InternedPath,
    update: &mut dyn FnMut(&mut DirectoryWatcher) -> bool,
  ) {
    if self
      .directories
      .remove_if_mut(key, |_, dw| update(dw))
      .is_some()
    {
      self.absent_dws.remove(key);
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
}

impl WatcherManager {
  #[cfg(feature = "testing")]
  pub(crate) fn with_follow_symlinks(mut self, follow_symlinks: bool) -> Self {
    self.follow_symlinks = follow_symlinks;
    self
  }

  #[cfg(feature = "testing")]
  pub fn unwatch_file(&self, path: &InternedPath, kind: WatcherSubKind) {
    let target = TargetRef::from_interned(path);
    let logical = LogicalPath::new(path.clone());
    if let Some(dir) = DirectoryWatcher::owner(path) {
      self.update_watcher(&dir, |watcher| {
        watcher
          .routes_mut()
          .entry_subscribers_mut()
          .remove(target, kind, &logical)
      });
    }
  }

  #[cfg(feature = "testing")]
  pub fn watch_directory(&self, dir: &InternedPath, start_time: u64) -> InternedPath {
    let norm = normalize_dir_path(dir);
    let logical = LogicalPath::new(dir.clone());
    let mut watcher = self.watcher_mut(&norm);
    watcher
      .routes_mut()
      .dir_subscribers_mut()
      .add(&logical, start_time);
    watcher.set_nested_watching(true);
    watcher.mark_exists_on_disk(os_dir_path(&norm).is_dir());
    norm
  }

  #[cfg(feature = "testing")]
  pub fn unwatch_directory(&self, dir: &InternedPath) {
    let logical = LogicalPath::new(dir.clone());
    self.update_watcher(dir, |watcher| {
      watcher.routes_mut().dir_subscribers_mut().remove(&logical);
      if !watcher.is_active_directory() {
        watcher.set_nested_watching(false);
      }
    });
  }

  pub(crate) fn collect_time_info_entries(&self) -> (TimeInfoEntries, TimeInfoEntries) {
    time_info::collect_time_info_entries(self)
  }

  pub(crate) fn is_closed(&self) -> bool {
    self.closed.load(Ordering::Acquire)
  }

  pub(crate) fn close(&self) {
    self.closed.store(true, Ordering::Release);
    self.dangling_symlinks.clear();
    let keys: Vec<_> = self
      .directories
      .iter()
      .map(|entry| entry.key().clone())
      .collect();
    for key in keys {
      if let Some(mut dw) = self.directories.get_mut(&key) {
        dw.scan_mut().cancel();
      }
    }
  }

  pub(crate) fn has_dangling_symlink_at_or_below(&self, norm: &InternedPath) -> bool {
    if self.dangling_symlinks.is_empty() {
      return false;
    }
    self.dangling_symlinks.contains_key(norm)
      || self
        .dangling_symlinks
        .iter()
        .any(|entry| entry.key().starts_with(norm))
  }

  /// Collects `(dangling_target, parent_dir)` pairs whose target is at or below
  /// `norm` (e.g. target itself or a missing ancestor appeared on disk).
  pub(crate) fn collect_dangling_symlinks_at_or_below(
    &self,
    norm: &InternedPath,
  ) -> Vec<(InternedPath, InternedPath)> {
    if self.dangling_symlinks.is_empty() {
      return Vec::new();
    }
    let mut matches = Vec::new();
    for entry in self.dangling_symlinks.iter() {
      let target = entry.key();
      if target == norm || target.starts_with(norm) {
        entry.value().for_each(|parent| {
          matches.push((target.clone(), parent.clone()));
        });
      }
    }
    matches
  }

  #[cfg(feature = "testing")]
  pub fn dangling_symlink_count(&self) -> usize {
    self.dangling_symlinks.len()
  }

  pub(crate) async fn is_ignored_path(&self, path: &Path) -> bool {
    self.ignored.is_ignored(path.as_str()).await
  }

  pub(crate) fn has_no_ignored(&self) -> bool {
    self.ignored.is_none()
  }

  pub(crate) fn has_async_ignored(&self) -> bool {
    self.ignored.is_async()
  }

  pub(crate) fn has_descendant_dw(&self, norm: &InternedPath) -> bool {
    self
      .ancestor_dw_counts
      .read()
      .expect("ancestor_dw_counts poisoned")
      .contains_key(norm)
  }

  pub(crate) fn parent_missing_logical_paths(&self, norm: &InternedPath) -> InternedPathSet {
    DirectoryWatcher::owner(norm)
      .and_then(|parent| self.directories.get(&parent))
      .map_or_else(InternedPathSet::default, |dw| {
        dw.routes().entry_subscribers().missing_logical_paths(norm)
      })
  }

  pub(crate) fn parent_has_missing_sub_for_logical(
    &self,
    norm: TargetRef<'_>,
    logical_dir: &LogicalPath,
  ) -> bool {
    DirectoryWatcher::owner(norm.as_interned())
      .and_then(|parent| self.directories.get(&parent))
      .is_some_and(|dw| {
        dw.routes()
          .entry_subscribers()
          .has_missing_for_normalized_logical(norm, logical_dir)
      })
  }

  // Walk `Forward` parent edges with cycle protection to find the earliest
  // active explicit directory start_time across all upstream contexts.
  pub(crate) fn min_ancestor_dir_start_time(&self, norm: &InternedPath) -> Option<u64> {
    let mut min_start = None::<u64>;
    let mut stack = vec![norm.clone()];
    let mut visited = SmallVisited::default();
    visited.insert(norm.clone());
    while let Some(dir) = stack.pop() {
      let Some(dw) = self.directories.get(&dir) else {
        continue;
      };
      if let Some(st) = dw.min_directory_start_time() {
        min_start = Some(min_start.map_or(st, |prev| prev.min(st)));
      }
      dw.routes().for_each_forward_parent(|parent| {
        if visited.insert(parent.clone()) {
          stack.push(parent.clone());
        }
      });
    }
    min_start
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

  /// External symlink target directories that need OS watches beyond the
  /// explicit analyzer patterns; platform `RecursiveMode` translation is
  /// delegated to [`crate::SymlinkWatchTarget`].
  #[inline(never)]
  pub(crate) fn external_symlink_watch_targets(&self) -> Vec<crate::SymlinkWatchTarget> {
    let mut targets = Vec::new();
    for entry in self.directories.iter() {
      let dw = entry.value();
      let dir = entry.key();
      if dw.exists_on_disk && dw.routes().has_non_lexical_forward_parent(dir) {
        targets.push(crate::SymlinkWatchTarget::Directory(dir.clone()));
      }
      if dw.routes().has_entry_forwards() {
        targets.push(crate::SymlinkWatchTarget::FileOwner(dir.clone()));
      }
    }
    if !self.dangling_symlinks.is_empty() {
      for entry in self.dangling_symlinks.iter() {
        if let Some(ancestor) = nearest_existing_dir(entry.key()) {
          targets.push(crate::SymlinkWatchTarget::DanglingAncestor(ancestor));
        }
      }
    }
    targets
  }

  #[cfg(feature = "testing")]
  pub fn attach_forward_edge(&self, parent: &InternedPath, target: &InternedPath) -> bool {
    self.attach_forward_directory(parent, target)
  }

  #[cfg(feature = "testing")]
  pub fn detach_forward_edge(&self, parent: &InternedPath, target: &InternedPath) {
    self.detach_forward_directory(parent, target);
  }

  #[cfg(feature = "testing")]
  pub fn watch_file(
    &self,
    path: &InternedPath,
    kind: WatcherSubKind,
    start_time: u64,
  ) -> Option<InternedPath> {
    let target = TargetRef::from_interned(path);
    let logical = LogicalPath::new(path.clone());
    self
      .attach_file(target, kind, &logical, start_time)
      .map(|o| o.dir)
  }
}

#[cfg(feature = "testing")]
impl ContextLookup for WatcherManager {
  fn logical_directories(&self, path: &InternedPath) -> Vec<InternedPath> {
    self.get(path).map_or_else(Vec::new, |watcher| {
      watcher
        .logical_directories()
        .into_iter()
        .map(LogicalPath::into_interned)
        .collect()
    })
  }
}
