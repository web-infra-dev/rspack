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

use dashmap::mapref::one::{Ref, RefMut};
#[cfg(not(unix))]
use rspack_paths::Utf8PathBuf as PathBuf;
use rspack_paths::{
  InternedPath, InternedPathDashMap, InternedPathDashSet, InternedPathSet, Utf8Path as Path,
};
use rspack_util::fx_hash::{FxHashMap, FxHashSet};

#[cfg(feature = "testing")]
use crate::directory_watcher::WatcherSubKind;
use crate::{
  FsEventKind, TimeInfoEntries,
  directory_watcher::DirectoryWatcher,
  ignored::IgnoredMatcher,
  paths::{LogicalPath, TargetRef},
};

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
  pub(crate) file_link_owner: Option<tokio::sync::mpsc::WeakUnboundedSender<crate::WatcherOp>>,
  pub(crate) links: Arc<crate::context_links::ContextLinks>,
  pub(crate) directory_links: Arc<crate::directory_links::DirectoryLinkIndex>,
  pub directories: Arc<InternedPathDashMap<DirectoryWatcher>>,
  ancestor_dw_counts: RwLock<FxHashMap<InternedPath, usize>>,
  pub(crate) absent_dws: InternedPathDashSet,
  swept_absent_subtrees: InternedPathDashSet,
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
      file_link_owner: None,
      links: Default::default(),
      directory_links: Default::default(),
      directories: Arc::new(InternedPathDashMap::default()),
      ancestor_dw_counts: RwLock::new(FxHashMap::default()),
      absent_dws: InternedPathDashSet::default(),
      swept_absent_subtrees: InternedPathDashSet::default(),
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
          self.swept_absent_subtrees.remove(&key);
        }
      }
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
      self.record_ancestor_dw_remove(key);
      if !self.has_descendant_dw(key) {
        self.swept_absent_subtrees.remove(key);
      }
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
  pub fn unwatch_file(&self, path: &InternedPath, kind: WatcherSubKind) {
    let target = TargetRef::from_interned(path);
    let logical = LogicalPath::new(path.clone());
    if let Some(dir) = DirectoryWatcher::owner(path) {
      self.update_watcher(&dir, |watcher| {
        watcher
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
    watcher.dir_subscribers_mut().add(&logical, start_time);
    watcher.set_nested_watching(true);
    watcher.mark_exists_on_disk(os_dir_path(&norm).is_dir());
    norm
  }

  #[cfg(feature = "testing")]
  pub fn unwatch_directory(&self, dir: &InternedPath) {
    let logical = LogicalPath::new(dir.clone());
    self.update_watcher(dir, |watcher| {
      watcher.dir_subscribers_mut().remove(&logical);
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

  pub(crate) fn collect_descendant_dws(&self, root: &InternedPath) -> Vec<InternedPath> {
    if !self.has_descendant_dw(root) {
      return Vec::new();
    }
    self
      .directories
      .iter()
      .filter(|entry| entry.key() != root && entry.key().starts_with(root))
      .map(|entry| entry.key().clone())
      .collect()
  }

  // A newly created symlink may have been a missing target or an unresolved
  // ancestor on the previous resolution, so it need not be a known hop.
  pub(crate) fn file_link_subscribers(&self, path: &InternedPath) -> FxHashSet<LogicalPath> {
    let mut files = FxHashSet::default();
    if let Some(parent) = DirectoryWatcher::owner(path)
      && let Some(dw) = self.get(&parent)
    {
      files.extend(dw.entry_subscribers().file_logical_paths(path));
    }
    let norm = normalize_dir_path(path);
    let descendants = self.collect_descendant_dws(&norm);
    for dir in std::iter::once(&norm).chain(&descendants) {
      if let Some(dw) = self.directories.get(dir) {
        files.extend(dw.entry_subscribers().all_file_logical_paths());
      }
    }
    files
  }

  pub(crate) fn is_subtree_swept(&self, norm: &InternedPath) -> bool {
    if self.swept_absent_subtrees.is_empty() {
      return false;
    }
    norm.ancestors().any(|ancestor| {
      self
        .swept_absent_subtrees
        .contains(&normalize_dir_path(&InternedPath::from(ancestor)))
    })
  }

  pub(crate) fn mark_subtree_swept(&self, norm: &InternedPath) {
    if self.directories.contains_key(norm) || self.has_descendant_dw(norm) {
      self.swept_absent_subtrees.insert(norm.clone());
    }
  }

  pub(crate) fn clear_swept_absent_ancestors(&self, path: &InternedPath) {
    if self.swept_absent_subtrees.is_empty() {
      return;
    }
    for ancestor in path.ancestors() {
      self
        .swept_absent_subtrees
        .remove(&normalize_dir_path(&InternedPath::from(ancestor)));
    }
  }

  pub(crate) fn parent_missing_logical_paths(&self, norm: &InternedPath) -> InternedPathSet {
    DirectoryWatcher::owner(norm)
      .and_then(|parent| self.directories.get(&parent))
      .map_or_else(InternedPathSet::default, |dw| {
        dw.entry_subscribers().missing_logical_paths(norm)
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
        dw.entry_subscribers()
          .has_missing_for_normalized_logical(norm, logical_dir)
      })
  }

  // Walk `parent_context` without path-length heuristics (Windows `InternedPath`
  // can keep `.\` spellings); track visited nodes on deep chains to break cycles.
  pub(crate) fn min_ancestor_dir_start_time(&self, norm: &InternedPath) -> Option<u64> {
    let (mut min_start, mut current, mut steps) = (None::<u64>, Some(norm.clone()), 0usize);
    let mut visited: Option<InternedPathSet> = None;
    while let Some(dir) = current {
      let Some(dw) = self.directories.get(&dir) else {
        break;
      };
      if steps >= 64 && !visited.get_or_insert_default().insert(dir) {
        break;
      }
      if let Some(st) = dw.min_directory_start_time() {
        min_start = Some(min_start.map_or(st, |prev| prev.min(st)));
      }
      current = dw.parent_context.clone();
      steps += 1;
    }
    min_start
  }

  pub(crate) fn covered_by_directory_link(&self, dir: &InternedPath) -> bool {
    crate::USE_DIRECTORY_WATCHES
      && crate::SEPARATE_LINK_WATCHES
      && self.follow_symlinks
      && dir.ancestors().skip(1).any(|parent| {
        self
          .get(&InternedPath::from(parent))
          .is_some_and(|dw| dw.directory_link.is_some())
      })
  }

  pub(crate) fn active_nested_directories(&self) -> Vec<InternedPath> {
    let mut dirs: Vec<_> = self
      .directories
      .iter()
      .filter(|entry| {
        entry.nested_watching
          && entry.exists_on_disk
          && entry.directory_link.is_none()
          && !entry.has_explicit_directory_sub()
      })
      .map(|entry| entry.key().clone())
      .collect();
    // Release the iterator's shard guards before looking up ancestors.
    dirs.retain(|dir| !self.covered_by_directory_link(dir));
    dirs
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
  fn subscriptions(&self, path: &InternedPath) -> DirectorySubscriptions {
    self
      .get(path)
      .map_or_else(Default::default, |watcher| DirectorySubscriptions {
        explicit: watcher.has_explicit_directory_sub(),
        parent: watcher.parent_context.clone(),
      })
  }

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
