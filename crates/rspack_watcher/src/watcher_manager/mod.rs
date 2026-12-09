mod lifecycle;

use std::{
  borrow::Cow,
  sync::{
    Arc, RwLock,
    atomic::{AtomicBool, Ordering},
  },
  time::SystemTime,
};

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
  DiskInputFileSystem, FsEventKind, WatchInputFileSystem,
  directory_watcher::DirectoryWatcher,
  ignored::IgnoredMatcher,
  time::{FileTime, ReportedBaseline},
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
  pub directories: Arc<InternedPathDashMap<DirectoryWatcher>>,
  ancestor_dw_counts: RwLock<FxHashMap<InternedPath, usize>>,
  pub(crate) absent_dws: InternedPathDashSet,
  pub(crate) ignored: Arc<IgnoredMatcher>,
  pub(crate) input_fs: Arc<dyn WatchInputFileSystem>,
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
    Self::with_input_fs(ignored, follow_symlinks, Arc::new(DiskInputFileSystem))
  }

  pub(crate) fn with_input_fs(
    ignored: Arc<IgnoredMatcher>,
    follow_symlinks: bool,
    input_fs: Arc<dyn WatchInputFileSystem>,
  ) -> Self {
    Self {
      directories: Arc::new(InternedPathDashMap::default()),
      ancestor_dw_counts: RwLock::new(FxHashMap::default()),
      absent_dws: InternedPathDashSet::default(),
      ignored,
      input_fs,
      follow_symlinks,
      closed: Arc::new(AtomicBool::new(false)),
    }
  }

  pub(crate) fn exists_in_input_fs(&self, path: &Path) -> bool {
    self.input_fs.exists(path)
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
    if let Some(dir) = DirectoryWatcher::owner(path) {
      self.update_watcher(&dir, |watcher| {
        watcher.remove_subscription(path, kind, path)
      });
    }
  }

  #[cfg(feature = "testing")]
  pub fn watch_directory(&self, dir: &InternedPath, start_time: u64) -> InternedPath {
    let norm = normalize_dir_path(dir);
    let mut watcher = self.watcher_mut(&norm);
    watcher.add_subscription(&norm, WatcherSubKind::Directory, dir, start_time);
    watcher.set_nested_watching(true);
    watcher.exists_on_disk = os_dir_path(&norm).is_dir();
    norm
  }

  #[cfg(feature = "testing")]
  pub fn unwatch_directory(&self, dir: &InternedPath) {
    self.update_watcher(dir, |watcher| {
      let watcher_path = watcher.path.clone();
      watcher.remove_subscription(&watcher_path, WatcherSubKind::Directory, dir);
      if !watcher.is_active_directory() {
        watcher.set_nested_watching(false);
      }
    });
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
        dw.cancel_scan();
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

  pub(crate) fn parent_has_missing_sub(&self, norm: &InternedPath) -> bool {
    DirectoryWatcher::owner(norm)
      .and_then(|parent| self.directories.get(&parent))
      .is_some_and(|dw| dw.has_missing_sub(norm))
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

  #[cfg(feature = "testing")]
  pub fn watch_file(
    &self,
    path: &InternedPath,
    kind: WatcherSubKind,
    start_time: u64,
  ) -> Option<InternedPath> {
    self.attach_file(path, kind, start_time).map(|o| o.dir)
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
