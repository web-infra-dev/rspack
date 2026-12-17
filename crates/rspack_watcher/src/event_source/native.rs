use std::sync::{Arc, Mutex};

use notify::{
  Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
  event::{ModifyKind, RenameMode},
};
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
/// Phase 1 registers each acquired directory directly (`NonRecursive`).
/// Milestone 3 extends `flush_plan()` with `reduce_plan` merging on macOS/Windows.
pub(crate) struct NativeEventSource {
  watcher: Option<RecommendedWatcher>,
  sink: EventSink,
  router: Arc<Mutex<RouterState>>,
  watches: SlotMap<OsWatchId, NativeWatchEntry>,
  /// Refcount per watched physical directory path so multiple `DirId`s sharing a
  /// watched path share a single underlying OS watch.
  watched_refcounts: InternedPathMap<usize>,
  pending_acquire: Vec<OsWatchId>,
  pending_release: Vec<PendingRelease>,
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
    }
  }

  pub(crate) fn canonical_dir_key(path: &InternedPath) -> InternedPath {
    std::fs::canonicalize(os_dir_path(path).as_ref())
      .map(|real| {
        normalize_dir_path(&InternedPath::from(strip_windows_verbatim(
          real.assert_utf8(),
        )))
      })
      .unwrap_or_else(|_| normalize_dir_path(path))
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
    }
  }
}

impl WatchEventSource for NativeEventSource {
  fn acquire(&mut self, dir_id: DirId, dir_path: InternedPath) -> OsWatchId {
    let logical_path = normalize_dir_path(&dir_path);
    let canonical_path = Self::canonical_dir_key(&logical_path);
    let mut parent_watches = SmallVec::new();
    #[cfg(target_os = "macos")]
    {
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
    }
    let id = self.watches.insert(NativeWatchEntry {
      dir_id,
      logical_path,
      canonical_path,
      parent_watches,
      active: false,
    });
    self.pending_acquire.push(id);
    id
  }

  fn release(&mut self, id: OsWatchId) {
    if let Some(entry) = self.watches.remove(id) {
      self.pending_release.push(PendingRelease {
        dir_id: entry.dir_id,
        logical_path: entry.logical_path,
        canonical_path: entry.canonical_path,
        parent_watches: entry.parent_watches,
        active: entry.active,
      });
    }
  }

  #[cfg(feature = "testing")]
  fn is_covered_by_recursive(&self, _id: OsWatchId) -> bool {
    false
  }

  fn flush_plan(&mut self) -> rspack_error::Result<()> {
    let acquires = std::mem::take(&mut self.pending_acquire);
    let mut first_err = None;
    for id in acquires {
      if let Err(err) = self.install_direct(id)
        && first_err.is_none()
      {
        first_err = Some(err);
      }
    }
    let releases = std::mem::take(&mut self.pending_release);
    for rel in releases {
      self.uninstall_entry(rel);
    }
    match first_err {
      Some(err) => Err(err),
      None => Ok(()),
    }
  }

  fn close(&mut self) {
    self.pending_acquire.clear();
    self.pending_release.clear();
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
    self.watched_refcounts.keys().cloned().collect()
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
        .map(|d| d.iter().copied().collect())
        .unwrap_or_default();
      let self_dirs = guard
        .canonical_to_dirs
        .get(&path)
        .map(|d| d.iter().copied().collect())
        .unwrap_or_default();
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
