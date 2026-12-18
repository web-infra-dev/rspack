mod attach;
mod prune;
mod time_info;

use std::sync::{
  Arc, Mutex, MutexGuard,
  atomic::{AtomicBool, Ordering},
};

use rspack_paths::{InternedPath, InternedPathSet, Utf8Path as Path};
use rspack_util::fx_hash::FxHashSet;

#[cfg(feature = "testing")]
use crate::graph::WatcherSubKind;
#[cfg(feature = "testing")]
use crate::paths::{TargetRef, normalize_dir_path};
use crate::{
  EventBatch, FsEventKind, TimeInfoEntries,
  graph::{DirGraph, SubId},
  ignored::IgnoredMatcher,
  paths::LogicalPath,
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

pub(crate) struct FileAttachOutcome {
  pub dir: InternedPath,
  pub sub_id: SubId,
  pub needs_initial_scan: bool,
  pub event_kind: Option<FsEventKind>,
}

pub(crate) struct DirAttachOutcome {
  pub norm: InternedPath,
  pub sub_id: SubId,
  pub needs_initial_scan: bool,
  pub events: EventBatch,
  pub nested_subdirs: Vec<InternedPath>,
}

/// Owns the single-threaded [`DirGraph`] of `DirNode`s and `Subscription` edges.
///
/// Lock-order invariant: never hold the `graph` mutex across an `.await` point.
pub struct WatcherManager {
  pub(crate) file_link_owner: Option<crate::actor::WeakActorTx>,
  graph: Mutex<DirGraph>,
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
      graph: Mutex::new(DirGraph::new(follow_symlinks)),
      ignored,
      follow_symlinks,
      closed: Arc::new(AtomicBool::new(false)),
    }
  }

  pub(crate) fn lock_graph(&self) -> MutexGuard<'_, DirGraph> {
    self.graph.lock().expect("dir graph lock poisoned")
  }

  pub(crate) fn collect_time_info_entries(&self) -> (TimeInfoEntries, TimeInfoEntries) {
    time_info::collect_time_info_entries(self)
  }

  pub(crate) fn is_closed(&self) -> bool {
    self.closed.load(Ordering::Acquire)
  }

  pub(crate) fn close(&self) {
    self.closed.store(true, Ordering::Release);
    let mut graph = self.lock_graph();
    for dw in graph.dirs.values_mut() {
      dw.scan_mut().cancel();
    }
  }

  pub(crate) async fn is_ignored_path(&self, path: &Path) -> bool {
    self.ignored.is_ignored(path.as_str()).await
  }

  pub(crate) fn needs_initial_scan(&self, dir: &InternedPath) -> bool {
    self
      .lock_graph()
      .get_dir(dir)
      .is_some_and(|dw| dw.scan().needs_initial_scan())
  }

  pub(crate) fn active_nested_directories(&self) -> Vec<InternedPath> {
    self.lock_graph().active_nested_directories()
  }

  pub(crate) fn symlink_file_aliases(&self, target: &InternedPath) -> Vec<InternedPath> {
    self.lock_graph().symlink_file_aliases(target)
  }

  pub(crate) fn symlink_file_watch_dirs(&self) -> InternedPathSet {
    self.lock_graph().symlink_file_watch_dirs()
  }

  pub(crate) fn file_link_subscribers(&self, path: &InternedPath) -> FxHashSet<LogicalPath> {
    self.lock_graph().file_link_subscribers(path)
  }

  pub(crate) fn total_file_records(&self) -> usize {
    self
      .lock_graph()
      .dirs
      .values()
      .map(|dw| dw.files.len())
      .sum()
  }

  #[cfg(feature = "testing")]
  pub(crate) fn dir_count(&self) -> usize {
    self.lock_graph().dirs.len()
  }

  #[cfg(feature = "testing")]
  pub fn dir_count_for_testing(&self) -> usize {
    self.dir_count()
  }

  #[cfg(feature = "testing")]
  pub fn sub_count(&self) -> usize {
    self.lock_graph().subs.len()
  }

  #[cfg(feature = "testing")]
  pub fn contains_dir(&self, path: &InternedPath) -> bool {
    self.lock_graph().contains_dir(path)
  }

  #[cfg(feature = "testing")]
  pub fn is_nested_watching(&self, path: &InternedPath) -> bool {
    self
      .lock_graph()
      .get_dir(path)
      .is_some_and(|dw| dw.nested_watching)
  }

  #[cfg(feature = "testing")]
  pub fn has_parent_guard(&self, path: &InternedPath) -> bool {
    self
      .lock_graph()
      .get_dir(path)
      .is_some_and(|dw| dw.parent_guard.is_some())
  }

  #[cfg(feature = "testing")]
  pub fn is_absent_dir(&self, path: &InternedPath) -> bool {
    let graph = self.lock_graph();
    graph
      .get_dir_id(path)
      .is_some_and(|id| graph.absent_dirs.contains(&id))
  }

  #[cfg(feature = "testing")]
  pub(crate) fn context_index_len(&self) -> usize {
    self
      .lock_graph()
      .dirs
      .values()
      .map(|dw| dw.context_files.len() + dw.directories.len())
      .sum()
  }

  #[cfg(feature = "testing")]
  pub fn unwatch_file(&self, path: &InternedPath, kind: WatcherSubKind) {
    let kind = crate::graph::ExternalEntryKind::from(kind);
    let logical = LogicalPath::new(path.clone());
    if let Some(dir) = crate::paths::owner_path(path) {
      let mut graph = self.lock_graph();
      let sub_id = graph.get_dir(&dir).and_then(|dw| {
        dw.entry_subs.get(path)?.iter().copied().find(|&id| {
          graph.subs.get(id).is_some_and(|s| {
            !s.closed
              && matches!(
                &s.consumer,
                crate::graph::SubConsumer::ExternalEntry { kind: k, logical: l }
                if *k == kind && l == &logical
              )
          })
        })
      });
      if let Some(id) = sub_id {
        graph.close_sub(id);
      }
    }
  }

  #[cfg(feature = "testing")]
  pub fn watch_directory(&self, dir: &InternedPath, start_time: u64) -> InternedPath {
    let norm = normalize_dir_path(dir);
    let logical = LogicalPath::new(dir.clone());
    let target = TargetRef::from_interned(&norm);
    self.attach_directory(target, &logical, start_time);
    norm
  }

  #[cfg(feature = "testing")]
  pub fn unwatch_directory(&self, dir: &InternedPath) {
    let logical = LogicalPath::new(dir.clone());
    let mut graph = self.lock_graph();
    let sub_id = graph.get_dir(dir).and_then(|dw| {
      dw.self_subs.iter().copied().find(|&id| {
        graph.subs.get(id).is_some_and(|s| {
          !s.closed
            && matches!(
              &s.consumer,
              crate::graph::SubConsumer::ExternalDir { logical: l } if l == &logical
            )
        })
      })
    });
    if let Some(id) = sub_id {
      graph.close_sub(id);
    }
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
      .attach_file(target, kind.into(), &logical, start_time)
      .map(|o| o.dir)
  }
}

#[cfg(feature = "testing")]
impl ContextLookup for WatcherManager {
  fn subscriptions(&self, path: &InternedPath) -> DirectorySubscriptions {
    let graph = self.lock_graph();
    graph
      .get_dir(path)
      .map_or_else(Default::default, |dw| DirectorySubscriptions {
        explicit: dw.has_explicit_directory_sub(&graph.subs),
        parent: dw
          .parent_context_dir(&graph.subs)
          .and_then(|pid| graph.dirs.get(pid))
          .map(|p| p.path.clone()),
      })
  }

  fn logical_directories(&self, path: &InternedPath) -> Vec<InternedPath> {
    let graph = self.lock_graph();
    graph.get_dir(path).map_or_else(Vec::new, |dw| {
      dw.logical_directories(&graph.subs)
        .into_iter()
        .map(LogicalPath::into_interned)
        .collect()
    })
  }
}
