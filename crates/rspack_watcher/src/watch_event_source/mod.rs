mod plan;
mod state;

use std::{
  sync::{Arc, Mutex, MutexGuard, Weak},
  time::Duration,
};

use notify::{
  Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
  event::{ModifyKind, RenameMode},
};
use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
use rspack_util::fx_hash::FxHashSet;

pub(crate) use self::state::WatchBackendMode;
#[cfg(feature = "testing")]
pub use self::state::{MockBackend, WatchOp};
use self::{
  plan::{
    PlannedTarget, collect_affected_anchors, collect_dirty, compute_recursive_roots,
    find_existing_directory, plan_dirty_targets, resolve_anchor_chain,
  },
  state::{
    AliasRoutes, DEFAULT_MODE, InvalidatedPaths, PhysicalDirId, WatchBackend, WatchInner,
    WatchState,
  },
};
use crate::{
  FsEventKind, paths::PathAccessor, trigger::Trigger, watcher_manager::normalize_dir_path,
};

const MAX_INVALIDATED_PATHS: usize = 1024;

pub(crate) struct WatchEventSource {
  mode: WatchBackendMode,
  inner: Mutex<WatchInner>,
  invalidated: Mutex<InvalidatedPaths>,
  alias_routes: AliasRoutes,
}

impl WatchEventSource {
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

  fn init_with(mode: WatchBackendMode, backend: WatchBackend) -> Self {
    Self {
      mode,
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
      .logical_to_physical
      .iter()
      .filter_map(|(dir, id)| {
        let refs = inner.state.logical_refs.get(dir).copied().unwrap_or(0);
        if refs == 0 {
          return None;
        }
        let pw = inner.state.physical_watches.get(id)?;
        Some((dir.clone(), pw.mode))
      })
      .collect()
  }

  #[cfg(feature = "testing")]
  pub(crate) fn physical_watch_count(&self) -> usize {
    self.lock_inner().state.physical_watches.len()
  }

  fn lock_inner(&self) -> MutexGuard<'_, WatchInner> {
    self.inner.lock().expect("watch event source poisoned")
  }

  pub(crate) fn is_non_recursive(&self) -> bool {
    self.mode == WatchBackendMode::NonRecursivePerDir
  }

  pub(crate) fn invalidate_path(&self, path: &InternedPath) {
    let mut inv = self.invalidated.lock().expect("invalidation poisoned");
    if !inv.all && inv.paths.insert(path.clone()) && inv.paths.len() >= MAX_INVALIDATED_PATHS {
      inv.mark_all();
    }
  }

  pub(crate) fn invalidate_all(&self) {
    let mut inv = self.invalidated.lock().expect("invalidation poisoned");
    inv.mark_all();
  }

  pub(crate) fn close(&self) {
    self.lock_inner().backend.close();
  }

  pub(crate) fn sync(&self, path_accessor: PathAccessor<'_>) -> rspack_error::Result<()> {
    let invalidated = std::mem::take(&mut *self.invalidated.lock().expect("invalidation poisoned"));
    let mut inner = self.lock_inner();
    let dirty = collect_dirty(&inner.state, &path_accessor, &invalidated);
    let non_recursive = self.mode == WatchBackendMode::NonRecursivePerDir;
    let plans = plan_dirty_targets(&inner.state, &path_accessor, &dirty, non_recursive);
    let result = match self.mode {
      WatchBackendMode::NonRecursivePerDir => sync_non_recursive(&mut inner, plans, &invalidated),
      WatchBackendMode::RecursiveRoots => sync_recursive_roots(&mut inner, plans),
    };
    self.alias_routes.sync_from(&inner.state);
    drop(inner);
    if result.is_err() {
      self.invalidate_all();
    }
    result
  }

  fn finish_context_install(
    &self,
    res: rspack_error::Result<Vec<InternedPath>>,
  ) -> rspack_error::Result<()> {
    res
      .inspect(|missing| missing.iter().for_each(|d| self.invalidate_path(d)))
      .inspect_err(|_| self.invalidate_all())
      .map(|_| ())
  }

  pub(crate) fn watch_context_subdirs(&self, dirs: &[InternedPath]) -> rspack_error::Result<()> {
    if self.mode != WatchBackendMode::NonRecursivePerDir || dirs.is_empty() {
      return Ok(());
    }
    let mut inner = self.lock_inner();
    let res = install_context_subdirs(&mut inner, dirs);
    self.alias_routes.sync_from(&inner.state);
    drop(inner);
    self.finish_context_install(res)
  }

  pub(crate) fn unwatch_context_subdirs(&self, dirs: &[InternedPath]) {
    if self.mode != WatchBackendMode::NonRecursivePerDir || dirs.is_empty() {
      return;
    }
    let mut inner = self.lock_inner();
    remove_context_subdirs(&mut inner, dirs);
    self.alias_routes.sync_from(&inner.state);
  }

  pub(crate) fn reconcile_context_subdirs(
    &self,
    desired: &InternedPathSet,
  ) -> rspack_error::Result<()> {
    if self.mode != WatchBackendMode::NonRecursivePerDir {
      return Ok(());
    }
    let mut inner = self.lock_inner();
    let desired_norm: InternedPathSet = desired.iter().map(normalize_dir_path).collect();
    let to_add: Vec<_> = desired_norm
      .difference(&inner.state.context_subdirs)
      .cloned()
      .collect();
    let to_remove: Vec<_> = inner
      .state
      .context_subdirs
      .difference(&desired_norm)
      .cloned()
      .collect();
    let res = install_context_subdirs_with_reclaim(&mut inner, &to_add, &to_remove);
    if res.is_ok() {
      for dir in to_remove {
        if inner.state.context_subdirs.remove(&dir) {
          inner.state.adjust_logical_ref(&dir, -1);
        }
      }
      inner.unwatch_zero_refs();
    }
    self.alias_routes.sync_from(&inner.state);
    drop(inner);
    self.finish_context_install(res)
  }

  /// Re-checks the physical `(dev, ino)` of any active logical watches at or below `dir`
  /// and rebinds immediately when a directory was replaced under the same path (#16).
  pub(crate) fn refresh_dir_watches_under(&self, dir: &InternedPath) -> rspack_error::Result<()> {
    if self.mode != WatchBackendMode::NonRecursivePerDir {
      return Ok(());
    }
    let norm = normalize_dir_path(dir);
    let mut inner = self.lock_inner();
    let matching: Vec<InternedPath> = inner
      .state
      .logical_to_physical
      .keys()
      .filter(|p| {
        inner.state.logical_refs.get(*p).copied().unwrap_or(0) > 0
          && (*p == &norm || p.as_path().starts_with(norm.as_path()))
      })
      .cloned()
      .collect();
    if matching.is_empty() {
      return Ok(());
    }
    let mut missing = Vec::new();
    let mut err_out = None;
    for watched in matching {
      if let Err(err) = inner.ensure_logical_watch(&watched, RecursiveMode::NonRecursive) {
        if matches!(inner.backend, WatchBackend::Notify(_))
          && matches!(err.kind, notify::ErrorKind::PathNotFound)
        {
          missing.push(watched);
          continue;
        }
        err_out = Some(rspack_error::error!(err.to_string()));
        break;
      }
    }
    self.alias_routes.sync_from(&inner.state);
    drop(inner);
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
  pub(crate) fn advance_anchors_for(&self, path: &InternedPath) {
    if self.mode != WatchBackendMode::NonRecursivePerDir {
      return;
    }
    let norm = normalize_dir_path(path);
    let mut inner = self.lock_inner();
    let affected = collect_affected_anchors(&inner.state.anchor_children, &norm);
    if affected.is_empty() {
      return;
    }
    let (mut res, mut syms) = (InternedPathMap::default(), InternedPathMap::default());
    let mut watch_failed = false;
    for target in affected {
      let Some((deepest, _, recheck, _)) =
        find_existing_directory(target.clone(), &mut res, &mut syms)
      else {
        continue;
      };
      if recheck {
        inner.state.symlink_dependent_paths.insert(target.clone());
      }
      let old_root = inner
        .state
        .anchored_chains
        .get(&target)
        .map(|c| c.root_anchor.clone());
      let new_chain = resolve_anchor_chain(old_root.as_ref(), &deepest);
      let mut chain_ok = true;
      for dir in &new_chain.watched_dirs {
        if let Err(err) = inner.ensure_logical_watch(dir, RecursiveMode::NonRecursive) {
          tracing::warn!(target: "rspack_watcher::watch_event_source", path = ?dir, "failed to advance anchor: {err:?}");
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
        .anchored_chains
        .get(&target)
        .map_or_default(|c| c.watched_dirs.clone());
      for dir in &new_chain.watched_dirs {
        inner.state.adjust_logical_ref(dir, 1);
      }
      for dir in &old_dirs {
        inner.state.adjust_logical_ref(dir, -1);
      }
      inner.state.set_anchor_chain(&target, new_chain);
    }
    inner.unwatch_zero_refs();
    self.alias_routes.sync_from(&inner.state);
    drop(inner);
    if watch_failed {
      self.invalidate_all();
    }
  }
}

fn ensure_watches_with_reclaim(
  inner: &mut WatchInner,
  dirs: &InternedPathSet,
  mode: RecursiveMode,
  obsolete_ids: &[PhysicalDirId],
) -> rspack_error::Result<()> {
  let mut reclaimed = false;
  for dir in dirs {
    match inner.ensure_logical_watch(dir, mode) {
      Ok(()) => {}
      Err(err)
        if !reclaimed
          && matches!(err.kind, notify::ErrorKind::MaxFilesWatch)
          && !obsolete_ids.is_empty() =>
      {
        reclaimed = true;
        for id in obsolete_ids {
          inner.reclaim_physical_watch(id);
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

fn compute_logical_deltas(
  state: &WatchState,
  plans: &[(InternedPath, Option<PlannedTarget>)],
) -> InternedPathMap<isize> {
  let mut logical_deltas: InternedPathMap<isize> = InternedPathMap::default();
  for (path, next) in plans {
    for old_dir in state.held_dirs_for(path) {
      *logical_deltas.entry(old_dir).or_default() -= 1;
    }
    if let Some(target) = next {
      for new_dir in target.required_dirs() {
        *logical_deltas.entry(new_dir).or_default() += 1;
      }
    }
  }
  logical_deltas
}

fn compute_obsolete_physical_ids(
  inner: &WatchInner,
  logical_deltas: &InternedPathMap<isize>,
  needed_dirs: &InternedPathSet,
) -> Vec<PhysicalDirId> {
  let mut needed_physical: FxHashSet<PhysicalDirId> = FxHashSet::default();
  for dir in needed_dirs {
    if let Some(id) = inner
      .backend
      .resolve_physical_id(dir, RecursiveMode::NonRecursive)
    {
      needed_physical.insert(id);
    }
  }
  let mut obsolete = Vec::new();
  for (phys_id, pw) in &inner.state.physical_watches {
    if needed_physical.contains(phys_id) {
      continue;
    }
    let delta: isize = pw
      .logical_dirs
      .iter()
      .map(|d| logical_deltas.get(d).copied().unwrap_or(0))
      .sum();
    if (pw.total_refs as isize) + delta <= 0 {
      obsolete.push(phys_id.clone());
    }
  }
  obsolete
}

fn sync_non_recursive(
  inner: &mut WatchInner,
  plans: Vec<(InternedPath, Option<PlannedTarget>)>,
  invalidated: &InvalidatedPaths,
) -> rspack_error::Result<()> {
  let logical_deltas = compute_logical_deltas(&inner.state, &plans);
  let mut dirs: InternedPathSet = plans
    .iter()
    .filter_map(|(_, next)| next.as_ref())
    .flat_map(PlannedTarget::required_dirs)
    .collect();
  if invalidated.all || !invalidated.paths.is_empty() {
    let stale_dirs: Vec<InternedPath> = inner
      .state
      .logical_to_physical
      .keys()
      .filter(|dir| {
        let cur = inner.state.logical_refs.get(*dir).copied().unwrap_or(0) as isize;
        let post = cur + logical_deltas.get(*dir).copied().unwrap_or(0);
        post > 0
          && (invalidated.all
            || dir
              .ancestors()
              .any(|a| invalidated.paths.contains(&InternedPath::from(a))))
      })
      .cloned()
      .collect();
    for dir in stale_dirs {
      if inner
        .backend
        .resolve_physical_id(&dir, RecursiveMode::NonRecursive)
        .is_some()
      {
        dirs.insert(dir);
      }
    }
  }
  let obsolete = compute_obsolete_physical_ids(inner, &logical_deltas, &dirs);
  ensure_watches_with_reclaim(inner, &dirs, RecursiveMode::NonRecursive, &obsolete)?;
  commit_plans(&mut inner.state, plans, false, None);
  inner.unwatch_zero_refs();
  Ok(())
}

fn sync_recursive_roots(
  inner: &mut WatchInner,
  plans: Vec<(InternedPath, Option<PlannedTarget>)>,
) -> rspack_error::Result<()> {
  let mut dir_deltas: InternedPathMap<isize> = InternedPathMap::default();
  for (path, next) in &plans {
    if let Some(Some(old_dir)) = inner.state.subscription_targets.get(path) {
      *dir_deltas.entry(old_dir.clone()).or_default() -= 1;
    }
    if let Some(dir) = next.as_ref().and_then(|t| t.dir.as_ref()) {
      *dir_deltas.entry(dir.clone()).or_default() += 1;
    }
  }
  let desired_roots = compute_recursive_roots(&inner.state.recursive_dir_refs, &dir_deltas);
  let obsolete: Vec<PhysicalDirId> = inner
    .state
    .physical_watches
    .iter()
    .filter(|(_, pw)| !desired_roots.contains(&pw.watched_path))
    .map(|(id, _)| id.clone())
    .collect();
  ensure_watches_with_reclaim(inner, &desired_roots, RecursiveMode::Recursive, &obsolete)?;
  commit_plans(&mut inner.state, plans, true, Some(&desired_roots));
  inner.unwatch_zero_refs();
  Ok(())
}

fn commit_plans(
  state: &mut WatchState,
  plans: Vec<(InternedPath, Option<PlannedTarget>)>,
  recursive: bool,
  desired_roots: Option<&InternedPathSet>,
) {
  for (path, next) in plans {
    state.symlink_dependent_paths.remove(&path);
    if recursive {
      if let Some(Some(old_dir)) = state.subscription_targets.remove(&path) {
        state.adjust_recursive_ref(&old_dir, -1);
      }
      if let Some(target) = next {
        if target.recheck {
          state.symlink_dependent_paths.insert(path.clone());
        }
        if let Some(ref dir) = target.dir {
          state.adjust_recursive_ref(dir, 1);
        }
        state.subscription_targets.insert(path, target.dir);
      }
      continue;
    }

    let old_dirs = state.held_dirs_for(&path);
    state.clear_anchor_chain(&path);
    state.subscription_targets.remove(&path);
    for old_dir in old_dirs {
      state.adjust_logical_ref(&old_dir, -1);
    }
    if let Some(target) = next {
      if target.recheck {
        state.symlink_dependent_paths.insert(path.clone());
      }
      if let Some(chain) = target.anchor_chain {
        for dir in &chain.watched_dirs {
          state.adjust_logical_ref(dir, 1);
        }
        state.set_anchor_chain(&path, chain);
        state.subscription_targets.insert(path, None);
      } else {
        if let Some(ref dir) = target.dir {
          state.adjust_logical_ref(dir, 1);
        }
        state.subscription_targets.insert(path, target.dir);
      }
    }
  }
  if let Some(roots) = desired_roots {
    for (dir, id) in &state.logical_to_physical {
      let keep = usize::from(roots.contains(dir));
      if keep == 0 {
        state.logical_refs.remove(dir);
      } else {
        state.logical_refs.insert(dir.clone(), 1);
      }
      if let Some(pw) = state.physical_watches.get_mut(id) {
        pw.total_refs = keep;
      }
    }
  }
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
        for old in obsolete_subdirs {
          if inner.state.context_subdirs.remove(old) {
            inner.state.adjust_logical_ref(old, -1);
          }
        }
        inner.unwatch_zero_refs();
        inner.ensure_logical_watch(&norm, RecursiveMode::NonRecursive)
      }
      Err(err) => Err(err),
    };
    if let Err(err) = watch_res {
      if matches!(inner.backend, WatchBackend::Notify(_))
        && matches!(err.kind, notify::ErrorKind::PathNotFound)
      {
        tracing::warn!(target: "rspack_watcher::watch_event_source", path = ?norm, "skip missing context subdir: {err:?}");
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

fn remove_context_subdirs(inner: &mut WatchInner, dirs: &[InternedPath]) {
  let norms: Vec<_> = dirs.iter().map(normalize_dir_path).collect();
  let removed: Vec<_> = inner
    .state
    .context_subdirs
    .iter()
    .filter(|p| {
      norms
        .iter()
        .any(|n| *p == n || p.as_path().starts_with(n.as_path()))
    })
    .cloned()
    .collect();
  for p in removed {
    inner.state.context_subdirs.remove(&p);
    inner.state.adjust_logical_ref(&p, -1);
  }
  inner.unwatch_zero_refs();
}

pub(crate) fn handle_event(event: Event, trigger: &Trigger, source: &WatchEventSource) {
  tracing::debug!(target: "rspack_watcher::fs_event", kind = ?event.kind, paths = ?event.paths, "fs_event");
  if event.need_rescan() {
    source.invalidate_all();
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
    let invalidate = !matches!(event.kind, EventKind::Modify(ModifyKind::Data(_)));
    for path in source.alias_routes.expand(raw_path) {
      if invalidate {
        source.invalidate_path(&path);
      }
      trigger.on_disk_event(&path, kind, appeared);
    }
  }
}
