mod plan;
mod state;

use std::{
  sync::{Arc, Mutex, MutexGuard, Weak},
  time::Duration,
};

use notify::{
  Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
  event::{ModifyKind, RemoveKind, RenameMode},
};
#[cfg(any(feature = "testing", target_os = "macos", target_os = "windows"))]
use rspack_paths::InternedPathMap;
use rspack_paths::{InternedPath, InternedPathSet};

#[cfg(any(feature = "testing", target_os = "macos", target_os = "windows"))]
use self::plan::{commit_recursive_plans, compute_recursive_roots};
pub(crate) use self::state::WatchBackendMode;
#[cfg(feature = "testing")]
pub use self::state::{MockBackend, WatchOp};
use self::{
  plan::{
    DirCache, PlannedTarget, collect_affected_anchors, collect_dirty,
    collect_evicted_and_stale_dirs, commit_non_recursive_plans, compute_logical_deltas,
    compute_obsolete_slots, find_existing_directory, plan_dirty_targets, resolve_anchor_chain,
  },
  state::{
    AliasRoutes, DEFAULT_MODE, InvalidatedPaths, WatchBackend, WatchInner, WatchState,
    warn_watch_source,
  },
};
use crate::{
  FsEventKind, paths::PathAccessor, trigger::Trigger, watcher_manager::normalize_dir_path,
};

const MAX_INVALIDATED_PATHS: usize = 1024;

pub(crate) struct WatchEventSource {
  #[cfg(feature = "testing")]
  mode: WatchBackendMode,
  inner: Mutex<WatchInner>,
  invalidated: Mutex<InvalidatedPaths>,
  alias_routes: AliasRoutes,
}

impl WatchEventSource {
  #[inline(always)]
  fn mode(&self) -> WatchBackendMode {
    #[cfg(feature = "testing")]
    {
      self.mode
    }
    #[cfg(not(feature = "testing"))]
    {
      DEFAULT_MODE
    }
  }

  pub(crate) fn new(
    follow_symlinks: bool,
    poll_interval: Option<u32>,
    trigger: Arc<Trigger>,
  ) -> Arc<Self> {
    let mut config = notify::Config::default().with_follow_symlinks(follow_symlinks);
    if let Some(poll) = poll_interval {
      config = config.with_poll_interval(Duration::from_millis(u64::from(poll)));
    }
    let source = Arc::new_cyclic(|weak: &Weak<Self>| {
      let (weak_source, trigger) = (weak.clone(), Arc::clone(&trigger));
      let watcher = <RecommendedWatcher as Watcher>::new(
        move |res: notify::Result<Event>| match res {
          Ok(ev) => {
            if let Some(src) = weak_source.upgrade() {
              handle_event(ev, &trigger, &src);
            }
          }
          Err(e) => {
            tracing::error!(target: "rspack_watcher::fs_event", "file watcher error: {e:?}");
            eprintln!("Error in file watcher: {e:?}");
          }
        },
        config,
      )
      .expect("Failed to create watch event source");
      Self::init_with(DEFAULT_MODE, WatchBackend::Notify(Some(watcher)))
    });
    trigger.attach_source(Arc::downgrade(&source));
    source
  }

  fn init_with(_mode: WatchBackendMode, backend: WatchBackend) -> Self {
    Self {
      #[cfg(feature = "testing")]
      mode: _mode,
      inner: Mutex::new(WatchInner {
        backend,
        state: WatchState::default(),
      }),
      invalidated: Mutex::new(InvalidatedPaths::default()),
      alias_routes: AliasRoutes::default(),
    }
  }

  #[cfg(feature = "testing")]
  fn init_attached(
    mode: WatchBackendMode,
    backend: WatchBackend,
    trigger: Arc<Trigger>,
  ) -> Arc<Self> {
    let s = Arc::new(Self::init_with(mode, backend));
    trigger.attach_source(Arc::downgrade(&s));
    s
  }

  #[cfg(feature = "testing")]
  pub(crate) fn new_planning(trigger: Arc<Trigger>) -> Arc<Self> {
    Self::init_attached(
      WatchBackendMode::NonRecursivePerDir,
      WatchBackend::Noop,
      trigger,
    )
  }

  #[cfg(feature = "testing")]
  pub(crate) fn new_with_mock(
    mode: WatchBackendMode,
    trigger: Arc<Trigger>,
    mock: Arc<MockBackend>,
  ) -> Arc<Self> {
    Self::init_attached(mode, WatchBackend::Mock(mock), trigger)
  }

  #[cfg(feature = "testing")]
  pub(crate) fn active_patterns(&self) -> Vec<(InternedPath, RecursiveMode)> {
    let inner = self.lock_inner();
    inner
      .state
      .logical_to_slot
      .iter()
      .filter_map(|(dir, &slot)| {
        let refs = inner.state.logical_refs.get(dir).copied().unwrap_or(0);
        if refs == 0 {
          return None;
        }
        let pw = inner.state.physical_watches[slot].as_ref()?;
        Some((dir.clone(), pw.mode))
      })
      .collect()
  }

  #[cfg(feature = "testing")]
  pub(crate) fn physical_watch_count(&self) -> usize {
    self
      .lock_inner()
      .state
      .physical_watches
      .iter()
      .filter(|slot| slot.is_some())
      .count()
  }

  fn lock_inner(&self) -> MutexGuard<'_, WatchInner> {
    self.inner.lock().expect("watch event source poisoned")
  }

  pub(crate) fn is_non_recursive(&self) -> bool {
    self.mode() == WatchBackendMode::NonRecursivePerDir
  }

  pub(crate) fn invalidate_path(&self, path: &InternedPath) {
    self.record_invalidation(path, true, false);
  }

  pub(crate) fn invalidate_all(&self) {
    let inv = &mut *self.invalidated.lock().expect("invalidation poisoned");
    inv.mark_all();
  }

  #[inline(never)]
  fn record_invalidation(&self, path: &InternedPath, invalidate: bool, evict: bool) {
    let evict = evict && self.is_non_recursive();
    if !invalidate && !evict {
      return;
    }
    let inv = &mut *self.invalidated.lock().expect("invalidation poisoned");
    if invalidate {
      insert_capped(&mut inv.paths, &mut inv.all, path.clone());
    }
    if evict {
      insert_capped(
        &mut inv.evicted_paths,
        &mut inv.evicted_all,
        normalize_dir_path(path),
      );
    }
  }

  fn evict_all(&self) {
    if !self.is_non_recursive() {
      return;
    }
    let inv = &mut *self.invalidated.lock().expect("invalidation poisoned");
    inv.mark_evicted_all();
  }

  pub(crate) fn close(&self) {
    self.lock_inner().backend.close();
  }

  pub(crate) fn sync(&self, path_accessor: PathAccessor<'_>) -> rspack_error::Result<()> {
    self.sync_with_obsolete_subdirs(path_accessor, &[])
  }

  pub(crate) fn collect_obsolete_context_subdirs(
    &self,
    is_live: impl Fn(&InternedPath) -> bool,
  ) -> Vec<InternedPath> {
    if !self.is_non_recursive() {
      return Vec::new();
    }
    let inner = self.lock_inner();
    let mut obsolete = Vec::new();
    for dir in &inner.state.context_subdirs {
      if !is_live(dir) {
        obsolete.push(dir.clone());
      }
    }
    obsolete
  }

  pub(crate) fn sync_with_obsolete_subdirs(
    &self,
    path_accessor: PathAccessor<'_>,
    obsolete_subdirs: &[InternedPath],
  ) -> rspack_error::Result<()> {
    let invalidated = std::mem::take(&mut *self.invalidated.lock().expect("invalidation poisoned"));
    let mut inner = self.lock_inner();
    let dirty = collect_dirty(&inner.state, &path_accessor, &invalidated);
    let non_recursive = self.mode() == WatchBackendMode::NonRecursivePerDir;
    let plans = plan_dirty_targets(&inner.state, &path_accessor, &dirty, non_recursive);
    let result = match self.mode() {
      WatchBackendMode::NonRecursivePerDir => {
        sync_non_recursive(&mut inner, plans, &invalidated, obsolete_subdirs)
      }
      #[cfg(any(feature = "testing", target_os = "macos", target_os = "windows"))]
      WatchBackendMode::RecursiveRoots => sync_recursive_roots(&mut inner, plans),
      #[cfg(not(any(feature = "testing", target_os = "macos", target_os = "windows")))]
      WatchBackendMode::RecursiveRoots => unreachable!(),
    };
    if non_recursive {
      self.alias_routes.sync_from(&mut inner.state);
    }
    drop(inner);
    if result.is_err() {
      self.invalidate_all();
    }
    result
  }

  #[inline(never)]
  fn finish_context_install(
    &self,
    res: rspack_error::Result<Vec<InternedPath>>,
  ) -> rspack_error::Result<()> {
    match res {
      Ok(missing) => {
        for d in missing {
          self.invalidate_path(&d);
        }
        Ok(())
      }
      Err(err) => {
        self.invalidate_all();
        Err(err)
      }
    }
  }

  pub(crate) fn watch_context_subdirs(&self, dirs: &[InternedPath]) -> rspack_error::Result<()> {
    if !self.is_non_recursive() || dirs.is_empty() {
      return Ok(());
    }
    let mut inner = self.lock_inner();
    let res = install_context_subdirs(&mut inner, dirs);
    self.alias_routes.sync_from(&mut inner.state);
    drop(inner);
    self.finish_context_install(res)
  }

  #[cfg(feature = "testing")]
  pub(crate) fn unwatch_context_subdirs(&self, dirs: &[InternedPath]) {
    if !self.is_non_recursive() || dirs.is_empty() {
      return;
    }
    let mut inner = self.lock_inner();
    remove_context_subdirs(&mut inner, dirs);
    self.alias_routes.sync_from(&mut inner.state);
  }

  pub(crate) fn on_path_removed(&self, path: &InternedPath, file_only_remove: bool) {
    if !self.is_non_recursive() {
      return;
    }
    let norm = normalize_dir_path(path);
    let mut inner = self.lock_inner();
    if file_only_remove
      && !inner.state.context_subdirs.contains(&norm)
      && !inner.state.watched_path_to_slot.contains_key(&norm)
      && !inner.state.logical_to_slot.contains_key(&norm)
    {
      return;
    }
    remove_context_subdirs(&mut inner, std::slice::from_ref(&norm));
    let failed = inner.migrate_removed_watched_paths(&norm);
    self.alias_routes.sync_from(&mut inner.state);
    drop(inner);
    if failed {
      self.invalidate_all();
    }
  }

  /// Re-establishes kernel watches at or below `dir` after `notify`'s inotify backend
  /// silently evicted them on `MOVED_FROM` / `DELETE` / `DELETE_SELF` while the
  /// directory was moved away and restored under the same path and inode (#93).
  pub(crate) fn rebind_evicted_watches(&self, dir: &InternedPath) -> rspack_error::Result<()> {
    self.refresh_watches_under(dir, true)
  }

  #[inline(never)]
  pub(crate) fn reconcile_context_subdirs(
    &self,
    desired: &InternedPathSet,
  ) -> rspack_error::Result<()> {
    if !self.is_non_recursive() {
      return Ok(());
    }
    let mut inner = self.lock_inner();
    let mut desired_norm = InternedPathSet::default();
    for d in desired {
      desired_norm.insert(normalize_dir_path(d));
    }
    let mut to_add = Vec::new();
    for d in &desired_norm {
      if !inner.state.context_subdirs.contains(d) {
        to_add.push(d.clone());
      }
    }
    let mut to_remove = Vec::new();
    for d in &inner.state.context_subdirs {
      if !desired_norm.contains(d) {
        to_remove.push(d.clone());
      }
    }
    if to_add.is_empty() && to_remove.is_empty() {
      return Ok(());
    }
    let res = install_context_subdirs_with_reclaim(&mut inner, &to_add, &to_remove);
    if res.is_ok() {
      inner.state.release_context_subdirs(&to_remove);
      inner.unwatch_zero_refs();
    }
    self.alias_routes.sync_from(&mut inner.state);
    drop(inner);
    self.finish_context_install(res)
  }

  /// Re-checks the physical `(dev, ino)` of any active logical watches at or below `dir`
  /// and rebinds immediately when a directory was replaced under the same path (#16).
  pub(crate) fn refresh_dir_watches_under(&self, dir: &InternedPath) -> rspack_error::Result<()> {
    self.refresh_watches_under(dir, false)
  }

  #[inline(never)]
  fn refresh_watches_under(
    &self,
    dir: &InternedPath,
    mark_evicted: bool,
  ) -> rspack_error::Result<()> {
    if !self.is_non_recursive() {
      return Ok(());
    }
    let norm = normalize_dir_path(dir);
    let mut inner = self.lock_inner();
    let mut targets = Vec::new();
    let mut watched_paths = Vec::new();
    if mark_evicted {
      let state = &mut inner.state;
      for (watched_path, &slot) in &state.watched_path_to_slot {
        if (*watched_path == norm || watched_path.as_path().starts_with(norm.as_path()))
          && let Some(pw) = state.physical_watches[slot].as_mut()
          && pw.total_refs > 0
        {
          let target = if pw.logical_dirs.contains(watched_path) {
            watched_path.clone()
          } else if let Some(first) = pw.logical_dirs.iter().next() {
            first.clone()
          } else {
            continue;
          };
          pw.evicted = true;
          watched_paths.push(watched_path.clone());
          targets.push(target);
        }
      }
    } else {
      for (p, &refs) in &inner.state.logical_refs {
        if refs > 0 && (*p == norm || p.as_path().starts_with(norm.as_path())) {
          targets.push(p.clone());
        }
      }
    }
    if targets.is_empty() {
      return Ok(());
    }
    let mut missing = Vec::new();
    let mut err_out = None;
    for (idx, target) in targets.into_iter().enumerate() {
      if let Err(err) = inner.ensure_logical_watch(&target, RecursiveMode::NonRecursive) {
        if matches!(inner.backend, WatchBackend::Notify(_))
          && matches!(err.kind, notify::ErrorKind::PathNotFound)
        {
          if mark_evicted {
            inner.migrate_removed_watched_paths(&watched_paths[idx]);
          }
          missing.push(target);
          continue;
        }
        err_out = Some(rspack_error::error!(err.to_string()));
        break;
      }
    }
    self.alias_routes.sync_from(&mut inner.state);
    drop(inner);
    if mark_evicted && err_out.is_none() {
      self
        .invalidated
        .lock()
        .expect("invalidation poisoned")
        .evicted_paths
        .remove(&norm);
    }
    for m in missing {
      self.invalidate_path(&m);
    }
    if let Some(err) = err_out {
      self.invalidate_all();
      return Err(err);
    }
    Ok(())
  }

  /// Advances or retreats ancestor-chain anchors on `"rspack-fs-event-filter"`.
  /// Must never run inside `notify`'s `handle_event` callback because
  /// `INotifyWatcher::watch` blocks on `notify`'s single-threaded `EventLoop`.
  #[inline(never)]
  pub(crate) fn advance_anchors_for(&self, path: &InternedPath) {
    if !self.is_non_recursive() {
      return;
    }
    let norm = normalize_dir_path(path);
    let mut inner = self.lock_inner();
    let affected = collect_affected_anchors(&inner.state.anchor_children, &norm);
    if affected.is_empty() {
      return;
    }
    let mut cache = DirCache::default();
    let mut watch_failed = false;
    for target in affected {
      let Some((deepest, _, recheck, _)) = find_existing_directory(target.clone(), &mut cache)
      else {
        continue;
      };
      if recheck {
        inner.state.symlink_dependent_paths.insert(target.clone());
      }
      let old_root = inner.state.anchor_roots.get(&target).cloned();
      let (new_root, new_dirs) = resolve_anchor_chain(old_root.as_ref(), &deepest);
      let mut chain_ok = true;
      for dir in &new_dirs {
        if let Err(err) = inner.ensure_logical_watch(dir, RecursiveMode::NonRecursive) {
          warn_watch_source(dir, "failed to advance anchor", &err);
          watch_failed = true;
          chain_ok = false;
          break;
        }
      }
      if !chain_ok {
        continue;
      }
      let old_dirs = inner
        .state
        .anchor_dirs
        .get(&target)
        .cloned()
        .unwrap_or_default();
      for dir in &new_dirs {
        inner.state.adjust_logical_ref(dir, 1);
      }
      for dir in &old_dirs {
        inner.state.adjust_logical_ref(dir, -1);
      }
      inner.state.set_anchor_chain(&target, new_root, new_dirs);
    }
    inner.unwatch_zero_refs();
    self.alias_routes.sync_from(&mut inner.state);
    drop(inner);
    if watch_failed {
      self.invalidate_all();
    }
  }
}

#[inline(never)]
fn ensure_watches_with_reclaim(
  inner: &mut WatchInner,
  dirs: &InternedPathSet,
  mode: RecursiveMode,
  obsolete_slots: impl FnOnce(&WatchInner) -> Vec<usize>,
) -> rspack_error::Result<()> {
  let mut obsolete_fn = Some(obsolete_slots);
  for dir in dirs {
    match inner.ensure_logical_watch(dir, mode) {
      Ok(()) => {}
      Err(err) if matches!(err.kind, notify::ErrorKind::MaxFilesWatch) => {
        let obsolete = obsolete_fn.take().map_or_default(|f| f(inner));
        if obsolete.is_empty() {
          inner.unwatch_zero_refs();
          return Err(rspack_error::error!(err.to_string()));
        }
        for slot in obsolete {
          inner.reclaim_slot(slot);
        }
        if let Err(retry_err) = inner.ensure_logical_watch(dir, mode) {
          inner.unwatch_zero_refs();
          return Err(rspack_error::error!(retry_err.to_string()));
        }
      }
      Err(err) => {
        inner.unwatch_zero_refs();
        return Err(rspack_error::error!(err.to_string()));
      }
    }
  }
  Ok(())
}

#[inline(never)]
fn sync_non_recursive(
  inner: &mut WatchInner,
  plans: Vec<(InternedPath, Option<PlannedTarget>)>,
  invalidated: &InvalidatedPaths,
  obsolete_subdirs: &[InternedPath],
) -> rspack_error::Result<()> {
  let logical_deltas = compute_logical_deltas(&inner.state, &plans, obsolete_subdirs);
  let mut dirs = InternedPathSet::default();
  for (_, next) in &plans {
    if let Some(target) = next {
      for d in target.required_dirs() {
        dirs.insert(d);
      }
    }
  }
  collect_evicted_and_stale_dirs(inner, invalidated, &logical_deltas, &mut dirs);
  ensure_watches_with_reclaim(inner, &dirs, RecursiveMode::NonRecursive, |inner| {
    compute_obsolete_slots(inner, &logical_deltas, &dirs)
  })?;
  commit_non_recursive_plans(&mut inner.state, plans, obsolete_subdirs);
  inner.unwatch_zero_refs();
  Ok(())
}

#[cfg(any(feature = "testing", target_os = "macos", target_os = "windows"))]
#[inline(never)]
fn sync_recursive_roots(
  inner: &mut WatchInner,
  plans: Vec<(InternedPath, Option<PlannedTarget>)>,
) -> rspack_error::Result<()> {
  let mut dir_deltas: InternedPathMap<usize> = InternedPathMap::default();
  for (path, next) in &plans {
    if let Some(old_dir) = inner.state.subscription_targets.get(path) {
      let entry = dir_deltas.entry(old_dir.clone()).or_default();
      *entry = entry.wrapping_sub(1);
    }
    if let Some(dir) = next.as_ref().and_then(|t| t.dir.as_ref()) {
      let entry = dir_deltas.entry(dir.clone()).or_default();
      *entry = entry.wrapping_add(1);
    }
  }
  let desired_roots = compute_recursive_roots(&inner.state.recursive_dir_refs, &dir_deltas);
  ensure_watches_with_reclaim(inner, &desired_roots, RecursiveMode::Recursive, |inner| {
    let mut obsolete = Vec::new();
    for (slot, entry) in inner.state.physical_watches.iter().enumerate() {
      if let Some(pw) = entry
        && !desired_roots.contains(&pw.watched_path)
      {
        obsolete.push(slot);
      }
    }
    obsolete
  })?;
  commit_recursive_plans(&mut inner.state, plans, &desired_roots);
  inner.unwatch_zero_refs();
  Ok(())
}

fn install_context_subdirs(
  inner: &mut WatchInner,
  dirs: &[InternedPath],
) -> rspack_error::Result<Vec<InternedPath>> {
  install_context_subdirs_with_reclaim(inner, dirs, &[])
}

fn install_context_subdirs_with_reclaim(
  inner: &mut WatchInner,
  dirs: &[InternedPath],
  obsolete_subdirs: &[InternedPath],
) -> rspack_error::Result<Vec<InternedPath>> {
  let mut missing = Vec::new();
  let mut reclaimed = false;
  for dir in dirs {
    let norm = normalize_dir_path(dir);
    let already_tracked = inner.state.context_subdirs.contains(&norm);
    let watch_res = match inner.ensure_logical_watch(&norm, RecursiveMode::NonRecursive) {
      Ok(()) => Ok(()),
      Err(err)
        if !reclaimed
          && matches!(err.kind, notify::ErrorKind::MaxFilesWatch)
          && !obsolete_subdirs.is_empty() =>
      {
        reclaimed = true;
        inner.state.release_context_subdirs(obsolete_subdirs);
        inner.unwatch_zero_refs();
        inner.ensure_logical_watch(&norm, RecursiveMode::NonRecursive)
      }
      Err(err) => Err(err),
    };
    if let Err(err) = watch_res {
      if matches!(inner.backend, WatchBackend::Notify(_))
        && matches!(err.kind, notify::ErrorKind::PathNotFound)
      {
        warn_watch_source(&norm, "skip missing context subdir", &err);
        missing.push(norm);
        continue;
      }
      inner.unwatch_zero_refs();
      return Err(rspack_error::error!(err.to_string()));
    }
    if !already_tracked {
      inner.state.adjust_logical_ref(&norm, 1);
      inner.state.context_subdirs.insert(norm);
    }
  }
  Ok(missing)
}

fn insert_capped(set: &mut InternedPathSet, all: &mut bool, path: InternedPath) {
  if !*all && set.insert(path) && set.len() >= MAX_INVALIDATED_PATHS {
    *all = true;
    set.clear();
  }
}

fn remove_context_subdirs(inner: &mut WatchInner, dirs: &[InternedPath]) {
  if inner.state.context_subdirs.is_empty() {
    return;
  }
  let mut removed = Vec::new();
  for d in dirs {
    let norm = normalize_dir_path(d);
    for p in &inner.state.context_subdirs {
      if *p == norm || p.as_path().starts_with(norm.as_path()) {
        removed.push(p.clone());
      }
    }
  }
  if removed.is_empty() {
    return;
  }
  inner.state.release_context_subdirs(&removed);
  inner.unwatch_zero_refs();
}

pub(crate) fn handle_event(event: Event, trigger: &Trigger, source: &WatchEventSource) {
  tracing::debug!(target: "rspack_watcher::fs_event", kind = ?event.kind, paths = ?event.paths, "fs_event");
  if event.need_rescan() {
    source.invalidate_all();
    source.evict_all();
  }
  if event.paths.is_empty() {
    return;
  }
  for (index, raw_path) in event.paths.into_iter().map(InternedPath::from).enumerate() {
    let kind = match event.kind {
      EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(RenameMode::To)) => {
        FsEventKind::Create
      }
      EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(RenameMode::From)) => {
        FsEventKind::Remove
      }
      EventKind::Modify(ModifyKind::Name(RenameMode::Both)) if index == 0 => FsEventKind::Remove,
      EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => FsEventKind::Create,
      EventKind::Modify(
        ModifyKind::Data(_) | ModifyKind::Any | ModifyKind::Name(_) | ModifyKind::Metadata(_),
      ) => FsEventKind::Change,
      _ => return,
    };
    let appeared = kind == FsEventKind::Create
      || matches!(
        event.kind,
        EventKind::Modify(ModifyKind::Name(RenameMode::Any))
      );
    let raw_removed = kind == FsEventKind::Remove;
    let file_only_remove = matches!(event.kind, EventKind::Remove(RemoveKind::File));
    let evict = raw_removed && !file_only_remove;
    let invalidate = !matches!(event.kind, EventKind::Modify(ModifyKind::Data(_)));
    if !source.alias_routes.is_active() {
      source.record_invalidation(&raw_path, invalidate, evict);
      trigger.on_disk_event(&raw_path, kind, appeared, raw_removed, file_only_remove);
    } else {
      if evict {
        source.record_invalidation(&raw_path, false, true);
      }
      for path in source.alias_routes.expand(raw_path) {
        source.record_invalidation(&path, invalidate, evict);
        trigger.on_disk_event(&path, kind, appeared, raw_removed, file_only_remove);
      }
    }
  }
}
