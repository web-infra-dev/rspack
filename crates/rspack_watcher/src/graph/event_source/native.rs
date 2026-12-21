use std::sync::{Arc, Mutex};

use notify::{
  Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
  event::{ModifyKind, RenameMode},
};
#[cfg(any(target_os = "windows", feature = "testing"))]
use rspack_paths::InternedPathSet;
use rspack_paths::{AssertUtf8, InternedPath, InternedPathMap};
use slotmap::SlotMap;
use smallvec::SmallVec;

use super::{EventSink, OsEvent, WatchEventSource};
use crate::{
  FsEventKind,
  graph::{DirId, OsWatchId},
  link_resolver::strip_windows_verbatim,
  paths::{normalize_dir_path, os_dir_path, owner_path},
};

pub(crate) struct NativeWatchEntry {
  pub(crate) dir_id: DirId,
  pub(crate) logical_path: InternedPath,
  pub(crate) canonical_path: InternedPath,
  pub(crate) watch_path: InternedPath,
  #[cfg(not(target_os = "windows"))]
  pub(crate) parent_watches: SmallVec<[InternedPath; 1]>,
  #[cfg(not(target_os = "windows"))]
  pub(crate) active: bool,
}

#[cfg(any(not(target_os = "windows"), feature = "testing"))]
pub(crate) fn install_parent_watches<E>(
  watched_refcounts: &mut InternedPathMap<usize>,
  parent_watches: &[InternedPath],
  mut watch_dir: impl FnMut(&InternedPath) -> Result<(), E>,
) -> SmallVec<[InternedPath; 1]> {
  let mut installed = SmallVec::new();
  for parent in parent_watches {
    if let Some(p_count) = watched_refcounts.get_mut(parent) {
      *p_count += 1;
      installed.push(parent.clone());
    } else if watch_dir(parent).is_ok() {
      watched_refcounts.insert(parent.clone(), 1);
      installed.push(parent.clone());
    }
  }
  installed
}

#[cfg(any(target_os = "windows", feature = "testing"))]
fn is_notify_error_missing(err: &notify::Error) -> bool {
  matches!(err.kind, notify::ErrorKind::PathNotFound)
    || matches!(
      &err.kind,
      notify::ErrorKind::Io(io_err)
        if matches!(
          io_err.kind(),
          std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
        )
    )
}

#[cfg(any(target_os = "windows", feature = "testing"))]
pub(crate) fn is_notify_dir_gone(entry: &NativeWatchEntry, err: &notify::Error) -> bool {
  is_notify_error_missing(err) || !os_dir_path(&entry.logical_path).is_dir()
}

#[cfg(any(target_os = "windows", feature = "testing"))]
pub(crate) trait WindowsWatchOps {
  type Error;
  fn watch(&mut self, path: &InternedPath, mode: RecursiveMode) -> Result<(), Self::Error>;
  fn unwatch(&mut self, path: &InternedPath);
  fn is_dir_gone(&self, entry: &NativeWatchEntry, err: &Self::Error) -> bool;
}

#[cfg(any(target_os = "windows", feature = "testing"))]
fn covering_recursive_watch(
  active_os_watches: &InternedPathMap<RecursiveMode>,
  target: &InternedPath,
) -> Option<InternedPath> {
  active_os_watches
    .iter()
    .find(|(path, mode)| {
      **mode == RecursiveMode::Recursive
        && (*path == target || target.as_path().starts_with(path.as_path()))
    })
    .map(|(path, _)| path.clone())
}

#[cfg(any(target_os = "windows", feature = "testing"))]
pub(crate) fn apply_windows_watch_plan<O: WindowsWatchOps>(
  active_os_watches: &mut InternedPathMap<RecursiveMode>,
  desired: &InternedPathMap<(RecursiveMode, Vec<OsWatchId>)>,
  watches: &SlotMap<OsWatchId, NativeWatchEntry>,
  ops: &mut O,
  mut on_watch_error: impl FnMut(&NativeWatchEntry, &O::Error, bool),
) -> bool {
  let mut kept_paths = InternedPathSet::default();
  let mut retained_fallback = false;

  // Install or replace desired watches before removing stale ones so switching
  // scope never leaves an unwatched gap; notify 9 replaces modes atomically.
  for (path, (mode, member_ids)) in desired {
    if active_os_watches.get(path) == Some(mode) {
      kept_paths.insert(path.clone());
      continue;
    }
    match ops.watch(path, *mode) {
      Ok(()) => {
        active_os_watches.insert(path.clone(), *mode);
        kept_paths.insert(path.clone());
      }
      Err(err) => {
        if *mode == RecursiveMode::Recursive {
          let mut retained_recursive: Vec<InternedPath> = Vec::new();
          for id in member_ids {
            let Some(entry) = watches.get(*id) else {
              continue;
            };
            let target = &entry.watch_path;
            if active_os_watches.get(target) == Some(&RecursiveMode::Recursive)
              && !retained_recursive.contains(target)
            {
              kept_paths.insert(target.clone());
              retained_recursive.push(target.clone());
            }
          }
          for id in member_ids {
            let Some(entry) = watches.get(*id) else {
              continue;
            };
            let target = &entry.watch_path;
            if retained_recursive
              .iter()
              .any(|rec| target == rec || target.as_path().starts_with(rec.as_path()))
            {
              continue;
            }
            if target == path && ops.is_dir_gone(entry, &err) {
              on_watch_error(entry, &err, true);
              continue;
            }
            if active_os_watches.get(target) == Some(&RecursiveMode::NonRecursive) {
              kept_paths.insert(target.clone());
              continue;
            }
            if let Err(fallback_err) = ops.watch(target, RecursiveMode::NonRecursive) {
              let gone = ops.is_dir_gone(entry, &fallback_err);
              if !gone && let Some(covering) = covering_recursive_watch(active_os_watches, target) {
                kept_paths.insert(covering);
                retained_fallback = true;
              } else {
                on_watch_error(entry, &fallback_err, gone);
              }
            } else {
              active_os_watches.insert(target.clone(), RecursiveMode::NonRecursive);
              kept_paths.insert(target.clone());
            }
          }
        } else {
          let covering = covering_recursive_watch(active_os_watches, path);
          for id in member_ids {
            let Some(entry) = watches.get(*id) else {
              continue;
            };
            let gone = ops.is_dir_gone(entry, &err);
            if !gone && let Some(covering) = &covering {
              kept_paths.insert(covering.clone());
              retained_fallback = true;
            } else {
              on_watch_error(entry, &err, gone);
            }
          }
        }
      }
    }
  }

  let stale_paths: Vec<InternedPath> = active_os_watches
    .keys()
    .filter(|path| !kept_paths.contains(*path))
    .cloned()
    .collect();
  for path in stale_paths {
    active_os_watches.remove(&path);
    ops.unwatch(&path);
  }
  retained_fallback
}

#[cfg(not(target_os = "windows"))]
struct PendingRelease {
  dir_id: DirId,
  logical_path: InternedPath,
  canonical_path: InternedPath,
  watch_path: InternedPath,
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
/// Uses direct (`NonRecursive`) per-directory watches on Unix, and folds
/// descendant watches into already-watched ancestors (`Recursive`) on Windows
/// so `ReadDirectoryChangesW` does not hold child directory handles that block
/// renaming an ancestor directory. Full `reduce_plan` folding lands in a later PR.
pub(crate) struct NativeEventSource {
  watcher: Option<RecommendedWatcher>,
  sink: EventSink,
  router: Arc<Mutex<RouterState>>,
  watches: SlotMap<OsWatchId, NativeWatchEntry>,
  /// Refcount per watched physical directory path so multiple `DirId`s sharing a
  /// watched path share a single underlying OS watch in direct mode.
  #[cfg(not(target_os = "windows"))]
  watched_refcounts: InternedPathMap<usize>,
  #[cfg(not(target_os = "windows"))]
  pending_acquire: Vec<OsWatchId>,
  #[cfg(not(target_os = "windows"))]
  pending_release: Vec<PendingRelease>,
  #[cfg(target_os = "windows")]
  plan_dirty: bool,
  #[cfg(target_os = "windows")]
  active_os_watches: InternedPathMap<RecursiveMode>,
}

impl NativeEventSource {
  pub(crate) fn new(sink: EventSink) -> Self {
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
      #[cfg(not(target_os = "windows"))]
      watched_refcounts: InternedPathMap::default(),
      #[cfg(not(target_os = "windows"))]
      pending_acquire: Vec::new(),
      #[cfg(not(target_os = "windows"))]
      pending_release: Vec::new(),
      #[cfg(target_os = "windows")]
      plan_dirty: false,
      #[cfg(target_os = "windows")]
      active_os_watches: InternedPathMap::default(),
    }
  }

  pub(crate) fn canonical_dir_key(path: &InternedPath) -> InternedPath {
    std::fs::canonicalize(os_dir_path(path).as_ref()).map_or_else(
      |_| {
        normalize_dir_path(&InternedPath::from(strip_windows_verbatim(
          path.as_str().into(),
        )))
      },
      |real| {
        normalize_dir_path(&InternedPath::from(strip_windows_verbatim(
          real.assert_utf8(),
        )))
      },
    )
  }

  fn os_watch_path(logical_path: &InternedPath, canonical_path: &InternedPath) -> InternedPath {
    let stripped_logical = normalize_dir_path(&InternedPath::from(strip_windows_verbatim(
      logical_path.as_str().into(),
    )));
    if stripped_logical == *canonical_path {
      logical_path.clone()
    } else {
      canonical_path.clone()
    }
  }

  #[cfg(not(target_os = "windows"))]
  fn install_direct(&mut self, id: OsWatchId) -> Result<(), (DirId, rspack_error::Error)> {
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
    let logical_path = entry.logical_path.clone();
    let watch_path = entry.watch_path.clone();
    let parent_watches = entry.parent_watches.clone();

    {
      let mut router = self.router.lock().expect("router lock poisoned");
      router.insert(canonical.clone(), dir_id);
      if logical_path != canonical {
        router.insert(logical_path.clone(), dir_id);
      }
    }

    let count = self
      .watched_refcounts
      .entry(watch_path.clone())
      .or_insert(0);
    if *count == 0
      && let Err(err) = watcher.watch(
        os_dir_path(&watch_path).as_std_path(),
        RecursiveMode::NonRecursive,
      )
    {
      self.watched_refcounts.remove(&watch_path);
      {
        let mut router = self.router.lock().expect("router lock poisoned");
        router.remove(&canonical, dir_id);
        if logical_path != canonical {
          router.remove(&logical_path, dir_id);
        }
      }
      let gone = !os_dir_path(&logical_path).is_dir();
      (self.sink)(OsEvent::DirError { dir_id, gone });
      return Err((dir_id, rspack_error::error!(err.to_string())));
    }
    *count += 1;
    let installed_parents =
      install_parent_watches(&mut self.watched_refcounts, &parent_watches, |parent| {
        watcher.watch(
          os_dir_path(parent).as_std_path(),
          RecursiveMode::NonRecursive,
        )
      });
    entry.parent_watches = installed_parents;
    entry.active = true;
    Ok(())
  }

  #[cfg(not(target_os = "windows"))]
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

    for path in std::iter::once(&rel.watch_path).chain(rel.parent_watches.iter()) {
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
    }
  }

  #[cfg(target_os = "windows")]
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

  #[cfg(target_os = "windows")]
  fn flush_windows_ancestor_plan(&mut self) -> Result<(), Vec<(DirId, rspack_error::Error)>> {
    if !self.plan_dirty {
      return Ok(());
    }
    self.plan_dirty = false;
    self.sync_router_from_watches();

    let mut desired: InternedPathMap<(RecursiveMode, Vec<OsWatchId>)> = InternedPathMap::default();
    for (id, entry) in &self.watches {
      desired
        .entry(entry.watch_path.clone())
        .or_insert((RecursiveMode::NonRecursive, Vec::new()))
        .1
        .push(id);
    }

    if !desired.is_empty() {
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
    }

    let Some(mut watcher) = self.watcher.take() else {
      return Ok(());
    };

    let mut errors: Vec<(DirId, rspack_error::Error)> = Vec::new();
    let sink = &self.sink;

    struct NotifyWatchOps<'a>(&'a mut RecommendedWatcher);
    impl WindowsWatchOps for NotifyWatchOps<'_> {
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
    let retained_fallback = apply_windows_watch_plan(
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
    if errors.is_empty() {
      Ok(())
    } else {
      Err(errors)
    }
  }
}

impl WatchEventSource for NativeEventSource {
  fn acquire(&mut self, dir_id: DirId, dir_path: InternedPath) -> OsWatchId {
    let logical_path = normalize_dir_path(&dir_path);
    let canonical_path = Self::canonical_dir_key(&logical_path);
    let watch_path = Self::os_watch_path(&logical_path, &canonical_path);
    #[cfg(not(target_os = "windows"))]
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
          if !parent_watches.contains(&p_log_key) {
            parent_watches.push(p_log_key);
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
      watch_path,
      #[cfg(not(target_os = "windows"))]
      parent_watches,
      #[cfg(not(target_os = "windows"))]
      active: false,
    });
    #[cfg(target_os = "windows")]
    {
      self.plan_dirty = true;
    }
    #[cfg(not(target_os = "windows"))]
    {
      self.pending_acquire.push(id);
    }
    id
  }

  fn release(&mut self, id: OsWatchId) {
    if let Some(_entry) = self.watches.remove(id) {
      #[cfg(target_os = "windows")]
      {
        self.plan_dirty = true;
      }
      #[cfg(not(target_os = "windows"))]
      {
        self.pending_release.push(PendingRelease {
          dir_id: _entry.dir_id,
          logical_path: _entry.logical_path,
          canonical_path: _entry.canonical_path,
          watch_path: _entry.watch_path,
          parent_watches: _entry.parent_watches,
          active: _entry.active,
        });
      }
    }
  }

  #[cfg(feature = "testing")]
  fn is_covered_by_recursive(&self, _id: OsWatchId) -> bool {
    false
  }

  fn flush_plan(&mut self) -> Result<(), Vec<(DirId, rspack_error::Error)>> {
    #[cfg(target_os = "windows")]
    {
      self.flush_windows_ancestor_plan()
    }
    #[cfg(not(target_os = "windows"))]
    {
      let releases = std::mem::take(&mut self.pending_release);
      for rel in releases {
        self.uninstall_entry(rel);
      }
      let acquires = std::mem::take(&mut self.pending_acquire);
      let mut errors = Vec::new();
      for id in acquires {
        if let Err(err) = self.install_direct(id) {
          errors.push(err);
        }
      }
      if errors.is_empty() {
        Ok(())
      } else {
        Err(errors)
      }
    }
  }

  fn close(&mut self) {
    #[cfg(not(target_os = "windows"))]
    {
      self.pending_acquire.clear();
      self.pending_release.clear();
      self.watched_refcounts.clear();
    }
    #[cfg(target_os = "windows")]
    {
      self.plan_dirty = false;
      self.active_os_watches.clear();
    }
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
    #[cfg(target_os = "windows")]
    {
      self.active_os_watches.keys().cloned().collect()
    }
    #[cfg(not(target_os = "windows"))]
    {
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
      || (cfg!(target_os = "macos") && matches!(event.kind, EventKind::Modify(ModifyKind::Name(_))))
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
