use std::sync::{Arc, Mutex};

use notify::{
  Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
  event::{ModifyKind, RenameMode},
};
use rspack_paths::{AssertUtf8, InternedPath, InternedPathMap, InternedPathSet};
use rspack_util::fx_hash::FxHashSet;
use slotmap::SlotMap;
use smallvec::SmallVec;

use super::{
  EventSink, OsEvent, WatchEventSource,
  reduce_plan::{PlannedWatch, reduce_plan},
};
use crate::{
  FsEventKind,
  graph::{DirId, OsWatchId},
  link_resolver::strip_windows_verbatim,
  paths::{normalize_dir_path, os_dir_path, owner_path},
};

struct NativeWatchEntry {
  dir_id: DirId,
  logical_path: InternedPath,
  canonical_path: InternedPath,
  parent_watches: SmallVec<[InternedPath; 1]>,
  active: bool,
}

struct PendingRelease {
  dir_id: DirId,
  logical_path: InternedPath,
  canonical_path: InternedPath,
  parent_watches: SmallVec<[InternedPath; 1]>,
  active: bool,
}

#[derive(Default)]
pub(crate) struct RouterState {
  /// Canonical directory path -> active `DirId`s bound to that directory.
  pub(crate) canonical_to_dirs: InternedPathMap<SmallVec<[DirId; 1]>>,
}

impl RouterState {
  pub(crate) fn insert(&mut self, canonical: InternedPath, dir_id: DirId) {
    let list = self.canonical_to_dirs.entry(canonical).or_default();
    if !list.contains(&dir_id) {
      list.push(dir_id);
    }
  }

  pub(crate) fn remove(&mut self, canonical: &InternedPath, dir_id: DirId) {
    if let Some(list) = self.canonical_to_dirs.get_mut(canonical) {
      list.retain(|id| *id != dir_id);
      if list.is_empty() {
        self.canonical_to_dirs.remove(canonical);
      }
    }
  }
}

/// Native OS watch adapter backed by `notify::RecommendedWatcher`.
///
/// When `watch_limit` is configured (macOS/Windows default: `Some(100)`),
/// `flush_plan()` folds excess directory watches via [`reduce_plan`] into
/// recursive OS watches; otherwise each acquired directory is registered
/// individually (`NonRecursive`).
pub(crate) struct NativeEventSource {
  watcher: Option<RecommendedWatcher>,
  sink: EventSink,
  router: Arc<Mutex<RouterState>>,
  watches: SlotMap<OsWatchId, NativeWatchEntry>,
  /// Refcount per watched physical directory path so multiple `DirId`s sharing a
  /// watched path share a single underlying OS watch in direct mode.
  watched_refcounts: InternedPathMap<usize>,
  pending_acquire: Vec<OsWatchId>,
  pending_release: Vec<PendingRelease>,
  watch_limit: Option<usize>,
  plan_dirty: bool,
  active_os_watches: InternedPathMap<RecursiveMode>,
  covered_by_recursive: FxHashSet<OsWatchId>,
}

const DEFAULT_REDUCE_PLAN_LIMIT: Option<usize> = if cfg!(any(target_os = "macos", target_os = "windows"))
{
  Some(100)
} else {
  None
};

impl NativeEventSource {
  pub(crate) fn new(sink: EventSink) -> Self {
    Self::with_watch_limit(sink, DEFAULT_REDUCE_PLAN_LIMIT)
  }

  pub(crate) fn with_watch_limit(sink: EventSink, watch_limit: Option<usize>) -> Self {
    let router = Arc::new(Mutex::new(RouterState::default()));
    let router_for_cb = Arc::clone(&router);
    let sink_for_cb = Arc::clone(&sink);
    let config = notify::Config::default().with_follow_symlinks(false);
    let watcher = RecommendedWatcher::new(
      move |result: notify::Result<Event>| match result {
        Ok(event) => route_notify_event(event, &router_for_cb, sink_for_cb.as_ref()),
        Err(err) => {
          tracing::error!(target: "rspack_watcher::fs_event", "file watcher error: {err:?}");
          (sink_for_cb)(OsEvent::RescanAll);
        }
      },
      config,
    )
    .expect("Failed to create disk watcher");

    Self {
      watcher: Some(watcher),
      sink,
      router,
      watches: SlotMap::with_key(),
      watched_refcounts: InternedPathMap::default(),
      pending_acquire: Vec::new(),
      pending_release: Vec::new(),
      watch_limit,
      plan_dirty: false,
      active_os_watches: InternedPathMap::default(),
      covered_by_recursive: FxHashSet::default(),
    }
  }

  pub(crate) fn canonical_dir_key(path: &InternedPath) -> InternedPath {
    std::fs::canonicalize(os_dir_path(path).as_ref()).map_or_else(
      |_| normalize_dir_path(path),
      |real| {
        normalize_dir_path(&InternedPath::from(strip_windows_verbatim(
          real.assert_utf8(),
        )))
      },
    )
  }

  fn install_direct(&mut self, id: OsWatchId) -> rspack_error::Result<()> {
    let Some(watcher) = &mut self.watcher else {
      return Ok(());
    };
    let Some(entry) = self.watches.get_mut(id) else {
      return Ok(());
    };
    if entry.active {
      return Ok(());
    }
    let dir_id = entry.dir_id;
    let canonical = entry.canonical_path.clone();
    let watch_target = entry.logical_path.clone();
    let parent_watches = entry.parent_watches.clone();

    {
      let mut router = self.router.lock().expect("router lock poisoned");
      router.insert(canonical.clone(), dir_id);
      if watch_target != canonical {
        router.insert(watch_target.clone(), dir_id);
      }
    }

    let count = self.watched_refcounts.entry(watch_target.clone()).or_insert(0);
    if *count == 0
      && let Err(err) = watcher.watch(
        os_dir_path(&watch_target).as_std_path(),
        RecursiveMode::NonRecursive,
      )
    {
      self.watched_refcounts.remove(&watch_target);
      {
        let mut router = self.router.lock().expect("router lock poisoned");
        router.remove(&canonical, dir_id);
        if watch_target != canonical {
          router.remove(&watch_target, dir_id);
        }
      }
      let gone = matches!(
        err.kind,
        notify::ErrorKind::PathNotFound | notify::ErrorKind::Io(_)
      );
      (self.sink)(OsEvent::DirError { dir_id, gone });
      return Err(rspack_error::error!(err.to_string()));
    }
    *count += 1;
    for parent in &parent_watches {
      let p_count = self.watched_refcounts.entry(parent.clone()).or_insert(0);
      if *p_count == 0 {
        let _ = watcher.watch(
          os_dir_path(parent).as_std_path(),
          RecursiveMode::NonRecursive,
        );
      }
      *p_count += 1;
    }
    entry.active = true;
    Ok(())
  }

  fn uninstall_entry(&mut self, rel: PendingRelease) {
    if !rel.active {
      return;
    }
    {
      let mut router = self.router.lock().expect("router lock poisoned");
      router.remove(&rel.canonical_path, rel.dir_id);
      if rel.logical_path != rel.canonical_path {
        router.remove(&rel.logical_path, rel.dir_id);
      }
    }

    for path in std::iter::once(&rel.logical_path).chain(rel.parent_watches.iter()) {
      if let Some(count) = self.watched_refcounts.get_mut(path) {
        *count = count.saturating_sub(1);
        if *count == 0 {
          self.watched_refcounts.remove(path);
          if let Some(watcher) = &mut self.watcher
            && let Err(err) = watcher.unwatch(os_dir_path(path).as_std_path())
            && !matches!(err.kind, notify::ErrorKind::WatchNotFound)
          {
            tracing::warn!(
              target: "rspack_watcher::event_source",
              path = ?path,
              "failed to unwatch path: {err:?}"
            );
          }
        }
      }

      #[cfg(target_os = "windows")]
      {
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
              for id in ancestor_ids.iter().chain(child_ids.iter()) {
                new_covered.insert(*id);
              }
              ancestor_ids.extend(child_ids);
            }
          } else {
            ancestors.push(path);
          }
        }
      }
    }
  }

  fn sync_router_from_watches(&self) {
    let mut router = self.router.lock().expect("router lock poisoned");
    router.canonical_to_dirs.clear();
    for entry in self.watches.values() {
      router.insert(entry.canonical_path.clone(), entry.dir_id);
      if entry.logical_path != entry.canonical_path {
        router.insert(entry.logical_path.clone(), entry.dir_id);
      }
    }
  }

  fn flush_reduced_plan(&mut self, limit: usize) -> rspack_error::Result<()> {
    if !self.plan_dirty {
      return Ok(());
    }
    self.plan_dirty = false;
    self.sync_router_from_watches();

    let mut by_logical: InternedPathMap<Vec<OsWatchId>> = InternedPathMap::default();
    for (id, entry) in &self.watches {
      by_logical
        .entry(entry.logical_path.clone())
        .or_default()
        .push(id);
    }

    let mut desired: InternedPathMap<(RecursiveMode, Vec<OsWatchId>)> = InternedPathMap::default();
    let mut new_covered = FxHashSet::default();
    if !by_logical.is_empty() {
      let planned = reduce_plan(by_logical.into_iter().collect(), limit, |p| {
        std::fs::symlink_metadata(os_dir_path(p).as_ref())
          .is_ok_and(|meta| meta.file_type().is_symlink())
      });
      for PlannedWatch {
        root,
        recursive,
        items,
      } in &planned
      {
        let mode = if *recursive {
          RecursiveMode::Recursive
        } else {
          RecursiveMode::NonRecursive
        };
        let entry = desired.entry(root.clone()).or_insert((mode, Vec::new()));
        if *recursive {
          entry.0 = RecursiveMode::Recursive;
        }
        for (id, _) in items {
          if *recursive {
            new_covered.insert(*id);
          }
          entry.1.push(*id);
        }
      }

      #[cfg(target_os = "macos")]
      {
        let rec_roots: Vec<InternedPath> = desired
          .iter()
          .filter_map(|(path, (mode, _))| {
            (*mode == RecursiveMode::Recursive).then_some(path.clone())
          })
          .collect();
        let has_rec_ancestor = |path: &InternedPath| {
          path.as_path().ancestors().skip(1).any(|ancestor| {
            let norm = normalize_dir_path(&InternedPath::from(ancestor));
            rec_roots.contains(&norm)
          })
        };
        for PlannedWatch {
          root,
          recursive,
          items,
        } in &planned
        {
          if *recursive {
            if let Some(p_root) = owner_path(root)
              && &p_root != root
              && !has_rec_ancestor(&p_root)
            {
              desired
                .entry(p_root)
                .or_insert((RecursiveMode::NonRecursive, Vec::new()));
            }
          } else {
            for (id, _) in items {
              if let Some(entry) = self.watches.get(*id) {
                for parent in &entry.parent_watches {
                  if !has_rec_ancestor(parent) {
                    desired
                      .entry(parent.clone())
                      .or_insert((RecursiveMode::NonRecursive, Vec::new()));
                  }
                }
              }
            }
          }
        }
      }

      #[cfg(target_os = "windows")]
      {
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
              for id in ancestor_ids.iter().chain(child_ids.iter()) {
                new_covered.insert(*id);
              }
              ancestor_ids.extend(child_ids);
            }
          } else {
            ancestors.push(path);
          }
        }
      }
    }

    let Some(mut watcher) = self.watcher.take() else {
      self.covered_by_recursive = new_covered;
      return Ok(());
    };

    let mut installed_fallbacks = InternedPathSet::default();
    let mut first_err: Option<rspack_error::Error> = None;

    for (path, (mode, member_ids)) in &desired {
      if self.active_os_watches.get(path) == Some(mode) {
        continue;
      }
      if self.active_os_watches.contains_key(path) {
        let _ = watcher.unwatch(os_dir_path(path).as_std_path());
      }
      match watcher.watch(os_dir_path(path).as_std_path(), *mode) {
        Ok(()) => {
          self.active_os_watches.insert(path.clone(), *mode);
        }
        Err(err) => {
          if *mode == RecursiveMode::Recursive {
            for id in member_ids {
              new_covered.remove(id);
              let Some(entry) = self.watches.get(*id) else {
                continue;
              };
              let target = &entry.logical_path;
              if let Err(fallback_err) =
                watcher.watch(os_dir_path(target).as_std_path(), RecursiveMode::NonRecursive)
              {
                let gone = matches!(
                  fallback_err.kind,
                  notify::ErrorKind::PathNotFound | notify::ErrorKind::Io(_)
                );
                (self.sink)(OsEvent::DirError {
                  dir_id: entry.dir_id,
                  gone,
                });
                if first_err.is_none() {
                  first_err = Some(rspack_error::error!(fallback_err.to_string()));
                }
              } else {
                installed_fallbacks.insert(target.clone());
                self
                  .active_os_watches
                  .insert(target.clone(), RecursiveMode::NonRecursive);
              }
            }
          } else if !member_ids.is_empty() {
            let gone = matches!(
              err.kind,
              notify::ErrorKind::PathNotFound | notify::ErrorKind::Io(_)
            );
            for id in member_ids {
              if let Some(entry) = self.watches.get(*id) {
                (self.sink)(OsEvent::DirError {
                  dir_id: entry.dir_id,
                  gone,
                });
              }
            }
            if first_err.is_none() {
              first_err = Some(rspack_error::error!(err.to_string()));
            }
          }
        }
      }

      #[cfg(target_os = "windows")]
      {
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
              for id in ancestor_ids.iter().chain(child_ids.iter()) {
                new_covered.insert(*id);
              }
              ancestor_ids.extend(child_ids);
            }
          } else {
            ancestors.push(path);
          }
        }
      }
    }

    let stale_paths: Vec<InternedPath> = self
      .active_os_watches
      .keys()
      .filter(|path| !desired.contains_key(*path) && !installed_fallbacks.contains(*path))
      .cloned()
      .collect();
    for path in stale_paths {
      self.active_os_watches.remove(&path);
      if let Err(err) = watcher.unwatch(os_dir_path(&path).as_std_path())
        && !matches!(err.kind, notify::ErrorKind::WatchNotFound)
      {
        tracing::warn!(
          target: "rspack_watcher::event_source",
          path = ?path,
          "failed to unwatch stale path: {err:?}"
        );
      }
    }

    self.watcher = Some(watcher);
    self.covered_by_recursive = new_covered;
    match first_err {
      Some(err) => Err(err),
      None => Ok(()),
    }
  }
}

impl WatchEventSource for NativeEventSource {
  fn acquire(&mut self, dir_id: DirId, dir_path: InternedPath) -> OsWatchId {
    let logical_path = normalize_dir_path(&dir_path);
    let canonical_path = Self::canonical_dir_key(&logical_path);
    let parent_watches = {
      #[cfg(target_os = "macos")]
      {
        let mut parent_watches = SmallVec::new();
        if let Some(p_canon) = owner_path(&canonical_path)
          && p_canon != canonical_path
        {
          parent_watches.push(p_canon);
        }
        if let Some(p_log) = owner_path(&logical_path)
          && p_log != logical_path
        {
          let p_log_key = Self::canonical_dir_key(&p_log);
          if !parent_watches.contains(&p_log) && !parent_watches.contains(&p_log_key) {
            parent_watches.push(p_log);
          }
        }
        parent_watches
      }
      #[cfg(not(target_os = "macos"))]
      {
        SmallVec::new()
      }
    };
    let id = self.watches.insert(NativeWatchEntry {
      dir_id,
      logical_path,
      canonical_path,
      parent_watches,
      active: false,
    });
    if self.watch_limit.is_some() {
      self.plan_dirty = true;
    } else {
      self.pending_acquire.push(id);
    }
    id
  }

  fn release(&mut self, id: OsWatchId) {
    if let Some(entry) = self.watches.remove(id) {
      if self.watch_limit.is_some() {
        self.plan_dirty = true;
      } else {
        self.pending_release.push(PendingRelease {
          dir_id: entry.dir_id,
          logical_path: entry.logical_path,
          canonical_path: entry.canonical_path,
          parent_watches: entry.parent_watches,
          active: entry.active,
        });
      }
    }
  }

  #[cfg(feature = "testing")]
  fn is_covered_by_recursive(&self, id: OsWatchId) -> bool {
    self.covered_by_recursive.contains(&id)
  }

  fn flush_plan(&mut self) -> rspack_error::Result<()> {
    if let Some(limit) = self.watch_limit {
      return self.flush_reduced_plan(limit);
    }
    let releases = std::mem::take(&mut self.pending_release);
    for rel in releases {
      self.uninstall_entry(rel);
    }
    let acquires = std::mem::take(&mut self.pending_acquire);
    let mut first_err = None;
    for id in acquires {
      if let Err(err) = self.install_direct(id)
        && first_err.is_none()
      {
        first_err = Some(err);
      }
    }
    match first_err {
      Some(err) => Err(err),
      None => Ok(()),
    }
  }

  fn close(&mut self) {
    self.pending_acquire.clear();
    self.pending_release.clear();
    self.plan_dirty = false;
    self.active_os_watches.clear();
    self.covered_by_recursive.clear();
    self.watches.clear();
    self.watched_refcounts.clear();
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
    if self.watch_limit.is_some() {
      self.active_os_watches.keys().cloned().collect()
    } else {
      self.watched_refcounts.keys().cloned().collect()
    }
  }
}

pub(crate) fn route_notify_event(
  event: Event,
  router: &Mutex<RouterState>,
  sink: &(dyn Fn(OsEvent) + Send + Sync),
) {
  if event.need_rescan() {
    sink(OsEvent::RescanAll);
  }
  if event.paths.is_empty() {
    return;
  }

  for (index, raw_path) in event.paths.into_iter().enumerate() {
    let kind = match event.kind {
      EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(RenameMode::To)) => {
        FsEventKind::Create
      }
      EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(RenameMode::From)) => {
        FsEventKind::Remove
      }
      EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => {
        if index == 0 {
          FsEventKind::Remove
        } else {
          FsEventKind::Create
        }
      }
      EventKind::Modify(
        ModifyKind::Data(_) | ModifyKind::Any | ModifyKind::Name(_) | ModifyKind::Metadata(_),
      ) => FsEventKind::Change,
      _ => return,
    };
    let appeared = kind == FsEventKind::Create;

    let path = normalize_dir_path(&InternedPath::from(strip_windows_verbatim(
      raw_path.assert_utf8(),
    )));
    let parent = owner_path(&path);
    let file_name = path.file_name().map(str::to_owned);

    let (parent_dirs, self_dirs): (SmallVec<[DirId; 2]>, SmallVec<[DirId; 1]>) = {
      let guard = router.lock().expect("router lock poisoned");
      let parent_dirs = parent
        .as_ref()
        .and_then(|p| guard.canonical_to_dirs.get(p))
        .map_or_default(|d| d.iter().copied().collect());
      let self_dirs = guard
        .canonical_to_dirs
        .get(&path)
        .map_or_default(|d| d.iter().copied().collect());
      (parent_dirs, self_dirs)
    };

    for dir_id in parent_dirs {
      sink(OsEvent::Entry {
        dir_id,
        filename: file_name.clone(),
        kind,
        appeared,
      });
    }
    if kind == FsEventKind::Remove
      || (cfg!(target_os = "macos")
        && matches!(event.kind, EventKind::Modify(ModifyKind::Name(_))))
    {
      for dir_id in &self_dirs {
        sink(OsEvent::Entry {
          dir_id: *dir_id,
          filename: None,
          kind: FsEventKind::Remove,
          appeared: false,
        });
      }
    } else if matches!(
      event.kind,
      EventKind::Modify(ModifyKind::Metadata(_) | ModifyKind::Any)
    ) {
      for dir_id in &self_dirs {
        sink(OsEvent::Entry {
          dir_id: *dir_id,
          filename: None,
          kind: FsEventKind::Change,
          appeared: false,
        });
      }
    }
  }
}
