#![cfg_attr(not(target_os = "windows"), allow(dead_code))]

use std::sync::{Arc, Mutex};

use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use rspack_paths::{InternedPath, InternedPathMap};
#[cfg(feature = "testing")]
use rspack_util::fx_hash::FxHashSet;
use slotmap::SlotMap;
use smallvec::SmallVec;

#[cfg(feature = "testing")]
use super::watch_plan::covering_recursive_watch;
use super::{
  EventSink, OsEvent, WatchEventSource,
  common::{
    NativeWatchEntry, RouterState, canonical_dir_key, create_recommended_watcher, is_symlink_dir,
    os_watch_path,
  },
  reduce_plan::{PlannedWatch, reduce_plan},
  watch_plan::{WatchPlanOps, apply_watch_plan, is_notify_dir_gone},
};
use crate::{
  graph::{DirId, OsWatchId},
  paths::{normalize_dir_path, os_dir_path},
};

/// Matches watchpack's Windows `watcherLimit` (10000); `ReadDirectoryChangesW`
/// handles are independent per watched directory, so folding only kicks in on
/// very large trees while ancestor/descendant overlap is always collapsed.
pub(crate) const DEFAULT_WINDOWS_WATCH_LIMIT: usize = 10_000;

/// Windows native watch adapter backed by `ReadDirectoryChangesW`.
///
/// Always folds nested ancestor/descendant watches into a single `Recursive`
/// root so child directory handles never block parent deletion, and uses
/// `reduce_plan` once distinct watched directories exceed `watch_limit`.
pub(crate) struct WindowsEventSource {
  watcher: Option<RecommendedWatcher>,
  sink: EventSink,
  router: Arc<Mutex<RouterState>>,
  watches: SlotMap<OsWatchId, NativeWatchEntry>,
  watch_limit: usize,
  plan_dirty: bool,
  active_os_watches: InternedPathMap<RecursiveMode>,
  #[cfg(feature = "testing")]
  covered_by_recursive: FxHashSet<OsWatchId>,
}

impl WindowsEventSource {
  pub(crate) fn new(sink: EventSink) -> Self {
    Self::with_watch_limit(sink, DEFAULT_WINDOWS_WATCH_LIMIT)
  }

  pub(crate) fn with_watch_limit(sink: EventSink, watch_limit: usize) -> Self {
    let router = Arc::new(Mutex::new(RouterState::default()));
    let watcher = create_recommended_watcher(Arc::clone(&router), Arc::clone(&sink));
    Self {
      watcher: Some(watcher),
      sink,
      router,
      watches: SlotMap::with_key(),
      watch_limit: watch_limit.max(1),
      plan_dirty: false,
      active_os_watches: InternedPathMap::default(),
      #[cfg(feature = "testing")]
      covered_by_recursive: FxHashSet::default(),
    }
  }

  fn build_desired_plan(&self) -> InternedPathMap<(RecursiveMode, Vec<OsWatchId>)> {
    let mut by_watch_path: InternedPathMap<Vec<OsWatchId>> = InternedPathMap::default();
    for (id, entry) in &self.watches {
      by_watch_path
        .entry(entry.watch_path.clone())
        .or_default()
        .push(id);
    }
    if by_watch_path.is_empty() {
      return InternedPathMap::default();
    }

    let planned = reduce_plan(
      by_watch_path.into_iter().collect(),
      self.watch_limit,
      is_symlink_dir,
    );
    let mut desired: InternedPathMap<(RecursiveMode, Vec<OsWatchId>)> = InternedPathMap::default();
    for PlannedWatch {
      root,
      recursive,
      items,
    } in planned
    {
      let mode = if recursive {
        RecursiveMode::Recursive
      } else {
        RecursiveMode::NonRecursive
      };
      let entry = desired.entry(root).or_insert((mode, Vec::new()));
      if recursive {
        entry.0 = RecursiveMode::Recursive;
      }
      for (id, _) in items {
        entry.1.push(id);
      }
    }

    // Collapse any nested ancestor/descendant watches even below `watch_limit`
    // so Windows never holds overlapping directory handles on a subtree.
    let mut sorted: Vec<InternedPath> = desired.keys().cloned().collect();
    sorted.sort_by_key(|p| p.as_str().len());
    let mut ancestors: Vec<InternedPath> = Vec::new();
    for path in sorted {
      if let Some(ancestor) = ancestors
        .iter()
        .find(|a| path != **a && path.as_path().starts_with(a.as_path()))
      {
        if let Some((_, child_ids)) = desired.remove(&path)
          && let Some((mode, ancestor_ids)) = desired.get_mut(ancestor)
        {
          *mode = RecursiveMode::Recursive;
          ancestor_ids.extend(child_ids);
        }
      } else {
        ancestors.push(path);
      }
    }

    desired
  }
}

impl WatchEventSource for WindowsEventSource {
  fn acquire(&mut self, dir_id: DirId, dir_path: InternedPath) -> OsWatchId {
    let logical_path = normalize_dir_path(&dir_path);
    let canonical_path = canonical_dir_key(&logical_path);
    let watch_path = os_watch_path(&logical_path, &canonical_path);
    let id = self.watches.insert(NativeWatchEntry {
      dir_id,
      logical_path,
      canonical_path,
      watch_path,
      parent_watches: SmallVec::new(),
      active: false,
    });
    self.plan_dirty = true;
    id
  }

  fn release(&mut self, id: OsWatchId) {
    if self.watches.remove(id).is_some() {
      self.plan_dirty = true;
    }
  }

  #[cfg(feature = "testing")]
  fn is_covered_by_recursive(&self, id: OsWatchId) -> bool {
    self.covered_by_recursive.contains(&id)
  }

  fn flush_plan(&mut self) -> Result<(), Vec<(DirId, rspack_error::Error)>> {
    if !self.plan_dirty {
      return Ok(());
    }
    self.plan_dirty = false;
    self
      .router
      .lock()
      .expect("router lock poisoned")
      .sync_from_entries(self.watches.values());

    let desired = self.build_desired_plan();
    let Some(mut watcher) = self.watcher.take() else {
      #[cfg(feature = "testing")]
      self.covered_by_recursive.clear();
      return Ok(());
    };

    let mut errors: Vec<(DirId, rspack_error::Error)> = Vec::new();
    let sink = &self.sink;

    struct NotifyWatchOps<'a>(&'a mut RecommendedWatcher);
    impl WatchPlanOps for NotifyWatchOps<'_> {
      type Error = notify::Error;
      fn watch(&mut self, path: &InternedPath, mode: RecursiveMode) -> Result<(), Self::Error> {
        self.0.watch(os_dir_path(path).as_std_path(), mode)
      }
      fn unwatch(&mut self, path: &InternedPath) {
        if let Err(err) = self.0.unwatch(os_dir_path(path).as_std_path())
          && !matches!(err.kind, notify::ErrorKind::WatchNotFound)
        {
          tracing::warn!(
            target: "rspack_watcher::event_source",
            path = ?path,
            "failed to unwatch stale path: {err:?}"
          );
        }
      }
      fn is_dir_gone(&self, entry: &NativeWatchEntry, err: &Self::Error) -> bool {
        is_notify_dir_gone(entry, err)
      }
    }

    let mut ops = NotifyWatchOps(&mut watcher);
    let retained_fallback = apply_watch_plan(
      &mut self.active_os_watches,
      &desired,
      &self.watches,
      &mut ops,
      |entry, err, gone| {
        (sink)(OsEvent::DirError {
          dir_id: entry.dir_id,
          gone,
        });
        errors.push((entry.dir_id, rspack_error::error!(err.to_string())));
      },
    );
    if retained_fallback {
      self.plan_dirty = true;
    }

    self.watcher = Some(watcher);
    #[cfg(feature = "testing")]
    {
      self.covered_by_recursive.clear();
      for (id, entry) in &self.watches {
        if covering_recursive_watch(&self.active_os_watches, &entry.watch_path).is_some() {
          self.covered_by_recursive.insert(id);
        }
      }
    }
    if errors.is_empty() {
      Ok(())
    } else {
      Err(errors)
    }
  }

  fn close(&mut self) {
    self.plan_dirty = false;
    self.active_os_watches.clear();
    #[cfg(feature = "testing")]
    self.covered_by_recursive.clear();
    self.watches.clear();
    self
      .router
      .lock()
      .expect("router lock poisoned")
      .canonical_to_dirs
      .clear();
    self.watcher.take();
  }

  #[cfg(feature = "testing")]
  fn watched_paths(&self) -> Vec<InternedPath> {
    self.active_os_watches.keys().cloned().collect()
  }
}
