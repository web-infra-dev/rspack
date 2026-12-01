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

#[cfg(any(feature = "testing", target_os = "macos", target_os = "windows"))]
use self::plan::compute_recursive_roots;
pub(crate) use self::state::WatchBackendMode;
#[cfg(feature = "testing")]
pub use self::state::{MockBackend, WatchOp};
use self::{
  plan::{
    DirCache, PlannedTarget, collect_affected_anchors, collect_dirty, find_existing_directory,
    plan_dirty_targets, resolve_anchor_chain,
  },
  state::{
    AliasRoutes, DEFAULT_MODE, InodeLookup, InvalidatedPaths, WatchBackend, WatchInner, WatchState,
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

  pub(crate) fn on_path_removed(&self, path: &InternedPath) {
    if !self.is_non_recursive() {
      return;
    }
    let norm = normalize_dir_path(path);
    let mut inner = self.lock_inner();
    remove_context_subdirs(&mut inner, std::slice::from_ref(&norm));
    let failed = inner.migrate_removed_watched_paths(&norm);
    self.alias_routes.sync_from(&mut inner.state);
    drop(inner);
    if failed {
      self.invalidate_all();
    }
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
      for dir in to_remove {
        if inner.state.context_subdirs.remove(&dir) {
          inner.state.adjust_logical_ref(&dir, -1);
        }
      }
      inner.unwatch_zero_refs();
    }
    self.alias_routes.sync_from(&mut inner.state);
    drop(inner);
    self.finish_context_install(res)
  }

  /// Re-checks the physical `(dev, ino)` of any active logical watches at or below `dir`
  /// and rebinds immediately when a directory was replaced under the same path (#16).
  #[inline(never)]
  pub(crate) fn refresh_dir_watches_under(&self, dir: &InternedPath) -> rspack_error::Result<()> {
    if !self.is_non_recursive() {
      return Ok(());
    }
    let norm = normalize_dir_path(dir);
    let mut inner = self.lock_inner();
    let mut matching = Vec::new();
    for p in inner.state.logical_to_slot.keys() {
      if inner.state.logical_refs.get(p).copied().unwrap_or(0) > 0
        && (*p == norm || p.as_path().starts_with(norm.as_path()))
      {
        matching.push(p.clone());
      }
    }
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
    self.alias_routes.sync_from(&mut inner.state);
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

/// Encodes signed per-directory refcount deltas in `InternedPathMap<usize>` via
/// two's complement wrapping arithmetic to reuse the existing `usize` map type.
fn compute_logical_deltas(
  state: &WatchState,
  plans: &[(InternedPath, Option<PlannedTarget>)],
  obsolete_subdirs: &[InternedPath],
) -> InternedPathMap<usize> {
  let mut logical_deltas: InternedPathMap<usize> = InternedPathMap::default();
  for (path, next) in plans {
    for old_dir in state.held_dirs_for(path) {
      let entry = logical_deltas.entry(old_dir).or_default();
      *entry = entry.wrapping_sub(1);
    }
    if let Some(target) = next {
      for new_dir in target.required_dirs() {
        let entry = logical_deltas.entry(new_dir).or_default();
        *entry = entry.wrapping_add(1);
      }
    }
  }
  for dir in obsolete_subdirs {
    if state.context_subdirs.contains(dir) {
      let entry = logical_deltas.entry(dir.clone()).or_default();
      *entry = entry.wrapping_sub(1);
    }
  }
  logical_deltas
}

#[inline(never)]
fn compute_obsolete_slots(
  inner: &WatchInner,
  logical_deltas: &InternedPathMap<usize>,
  needed_dirs: &InternedPathSet,
) -> Vec<usize> {
  let mut candidates = Vec::new();
  for (slot, entry) in inner.state.physical_watches.iter().enumerate() {
    let Some(pw) = entry else {
      continue;
    };
    let mut delta: isize = 0;
    for d in &pw.logical_dirs {
      delta += logical_deltas.get(d).copied().unwrap_or(0) as isize;
    }
    if (pw.total_refs as isize) + delta <= 0 {
      candidates.push(slot);
    }
  }
  if candidates.is_empty() {
    return candidates;
  }
  let mut needed_slots = vec![false; inner.state.physical_watches.len()];
  for dir in needed_dirs {
    let lookup = inner
      .backend
      .resolve_inode(dir, RecursiveMode::NonRecursive);
    if let Some(slot) = inner.lookup_slot(dir, lookup) {
      needed_slots[slot] = true;
    }
  }
  candidates.retain(|&slot| !needed_slots[slot]);
  candidates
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
  if invalidated.all || !invalidated.paths.is_empty() {
    let mut stale_dirs = Vec::new();
    for dir in inner.state.logical_to_slot.keys() {
      let cur = inner.state.logical_refs.get(dir).copied().unwrap_or(0) as isize;
      let post = cur + (logical_deltas.get(dir).copied().unwrap_or(0) as isize);
      if post > 0
        && (invalidated.all
          || dir
            .ancestors()
            .any(|a| invalidated.paths.contains(&InternedPath::from(a))))
      {
        stale_dirs.push(dir.clone());
      }
    }
    for dir in stale_dirs {
      if inner
        .backend
        .resolve_inode(&dir, RecursiveMode::NonRecursive)
        != InodeLookup::Missing
      {
        dirs.insert(dir);
      }
    }
  }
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

fn commit_non_recursive_plans(
  state: &mut WatchState,
  plans: Vec<(InternedPath, Option<PlannedTarget>)>,
  obsolete_subdirs: &[InternedPath],
) {
  for (path, next) in plans {
    state.symlink_dependent_paths.remove(&path);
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
      if let (Some(root), Some(dirs)) = (target.anchor_root, target.anchor_dirs) {
        for dir in &dirs {
          state.adjust_logical_ref(dir, 1);
        }
        state.set_anchor_chain(&path, root, dirs);
      } else if let Some(dir) = target.dir {
        state.adjust_logical_ref(&dir, 1);
        state.subscription_targets.insert(path, dir);
      }
    }
  }
  for dir in obsolete_subdirs {
    if state.context_subdirs.remove(dir) {
      state.adjust_logical_ref(dir, -1);
    }
  }
}

#[cfg(any(feature = "testing", target_os = "macos", target_os = "windows"))]
fn commit_recursive_plans(
  state: &mut WatchState,
  plans: Vec<(InternedPath, Option<PlannedTarget>)>,
  desired_roots: &InternedPathSet,
) {
  for (path, next) in plans {
    state.symlink_dependent_paths.remove(&path);
    if let Some(old_dir) = state.subscription_targets.remove(&path) {
      state.adjust_recursive_ref(&old_dir, -1);
    }
    if let Some(target) = next {
      if target.recheck {
        state.symlink_dependent_paths.insert(path.clone());
      }
      if let Some(dir) = target.dir {
        state.adjust_recursive_ref(&dir, 1);
        state.subscription_targets.insert(path, dir);
      }
    }
  }
  for (dir, &slot) in &state.logical_to_slot {
    let keep = usize::from(desired_roots.contains(dir));
    if keep == 0 {
      state.logical_refs.remove(dir);
    } else {
      state.logical_refs.insert(dir.clone(), 1);
    }
    if let Some(pw) = state.physical_watches[slot].as_mut() {
      pw.total_refs = keep;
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
  let mut norms = Vec::with_capacity(dirs.len());
  for d in dirs {
    norms.push(normalize_dir_path(d));
  }
  let mut removed = Vec::new();
  for p in &inner.state.context_subdirs {
    if norms
      .iter()
      .any(|n| p == n || p.as_path().starts_with(n.as_path()))
    {
      removed.push(p.clone());
    }
  }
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
    if !source.alias_routes.is_active() {
      if invalidate {
        source.invalidate_path(&raw_path);
      }
      trigger.on_disk_event(&raw_path, kind, appeared);
    } else {
      for path in source.alias_routes.expand(raw_path) {
        if invalidate {
          source.invalidate_path(&path);
        }
        trigger.on_disk_event(&path, kind, appeared);
      }
    }
  }
}
