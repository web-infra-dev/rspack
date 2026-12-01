use std::{
  path::{Component, Path, PathBuf},
  sync::{Arc, Mutex, MutexGuard, Weak},
  time::Duration,
};

use notify::{
  Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
  event::{ModifyKind, RenameMode},
};
use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
use rspack_util::fx_hash::FxHashMap;

use crate::{
  FsEventKind,
  paths::PathAccessor,
  trigger::Trigger,
  watcher_manager::{normalize_dir_path, os_dir_path},
};

const MAX_INVALIDATED_PATHS: usize = 1024;
type DirRes = (InternedPath, u32, bool, bool);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum WatchBackendMode {
  NonRecursivePerDir,
  RecursiveRoots,
}

#[cfg(any(
  feature = "testing",
  not(any(target_os = "macos", target_os = "windows"))
))]
const DEFAULT_MODE: WatchBackendMode = WatchBackendMode::NonRecursivePerDir;
#[cfg(all(
  not(feature = "testing"),
  any(target_os = "macos", target_os = "windows")
))]
const DEFAULT_MODE: WatchBackendMode = WatchBackendMode::RecursiveRoots;

#[cfg(feature = "testing")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchOp {
  Watch(InternedPath, RecursiveMode),
  Unwatch(InternedPath),
}

#[cfg(feature = "testing")]
#[derive(Default)]
pub struct MockBackend {
  ops: Mutex<Vec<WatchOp>>,
  fail_on: Mutex<InternedPathMap<(std::io::ErrorKind, String)>>,
}

#[cfg(feature = "testing")]
impl MockBackend {
  pub fn take_ops(&self) -> Vec<WatchOp> {
    std::mem::take(&mut *self.ops.lock().expect("mock ops poisoned"))
  }

  pub fn fail_watch(&self, path: InternedPath, kind: std::io::ErrorKind, msg: impl Into<String>) {
    let mut fail = self.fail_on.lock().expect("fail_on");
    fail.insert(normalize_dir_path(&path), (kind, msg.into()));
  }

  pub fn clear_fail(&self, path: &InternedPath) {
    let mut fail = self.fail_on.lock().expect("fail_on");
    fail.remove(&normalize_dir_path(path));
  }
}

enum WatchBackend {
  Notify(Option<RecommendedWatcher>),
  #[cfg(feature = "testing")]
  Noop,
  #[cfg(feature = "testing")]
  Mock(Arc<MockBackend>),
}

impl WatchBackend {
  fn watch(&mut self, path: &InternedPath, mode: RecursiveMode) -> notify::Result<()> {
    match self {
      Self::Notify(Some(w)) => w.watch(&os_dir_path(path), mode),
      #[cfg(feature = "testing")]
      Self::Mock(m) => {
        let norm = normalize_dir_path(path);
        if let Some((kind, msg)) = m.fail_on.lock().expect("fail_on").get(&norm).cloned() {
          return Err(notify::Error::io(std::io::Error::new(kind, msg)));
        }
        m.ops.lock().expect("ops").push(WatchOp::Watch(norm, mode));
        Ok(())
      }
      _ => Ok(()),
    }
  }

  fn unwatch(&mut self, path: &InternedPath) {
    match self {
      Self::Notify(Some(w)) => {
        if let Err(e) = w.unwatch(&os_dir_path(path))
          && !matches!(e.kind, notify::ErrorKind::WatchNotFound)
        {
          tracing::warn!(target: "rspack_watcher::watch_event_source", path = ?path, "failed to unwatch stale path: {e:?}");
        }
      }
      #[cfg(feature = "testing")]
      Self::Mock(m) => m
        .ops
        .lock()
        .expect("ops")
        .push(WatchOp::Unwatch(normalize_dir_path(path))),
      _ => {}
    }
  }

  #[allow(irrefutable_let_patterns)]
  fn close(&mut self) {
    if let Self::Notify(w) = self {
      drop(w.take());
    }
  }
}

#[derive(Debug, Clone)]
struct ActiveWatch {
  mode: RecursiveMode,
  refs: usize,
}

#[derive(Default)]
struct InvalidatedPaths {
  paths: InternedPathSet,
  all: bool,
}

impl InvalidatedPaths {
  fn mark_all(&mut self) {
    self.all = true;
    self.paths.clear();
  }
}

#[derive(Default)]
struct WatchState {
  active_watches: InternedPathMap<ActiveWatch>,
  subscription_targets: InternedPathMap<Option<InternedPath>>,
  anchored_targets: InternedPathMap<InternedPath>,
  anchor_children: InternedPathMap<InternedPathSet>,
  symlink_dependent_paths: InternedPathSet,
  context_subdirs: InternedPathSet,
  recursive_dir_refs: InternedPathMap<usize>,
}

impl WatchState {
  fn set_anchor(&mut self, target: &InternedPath, anchor: &InternedPath) {
    self.clear_anchor(target);
    self.anchored_targets.insert(target.clone(), anchor.clone());
    self
      .anchor_children
      .entry(anchor.clone())
      .or_default()
      .insert(target.clone());
  }

  fn clear_anchor(&mut self, target: &InternedPath) {
    if let Some(old) = self.anchored_targets.remove(target)
      && let Some(children) = self.anchor_children.get_mut(&old)
      && children.remove(target)
      && children.is_empty()
    {
      self.anchor_children.remove(&old);
    }
  }

  fn adjust_ref(&mut self, dir: &InternedPath, delta: isize) {
    if let Some(w) = self.active_watches.get_mut(dir) {
      w.refs = w.refs.saturating_add_signed(delta);
    }
  }

  fn adjust_recursive_ref(&mut self, dir: &InternedPath, delta: isize) {
    let next = (self.recursive_dir_refs.get(dir).copied().unwrap_or(0) as isize) + delta;
    if next <= 0 {
      self.recursive_dir_refs.remove(dir);
    } else {
      self.recursive_dir_refs.insert(dir.clone(), next as usize);
    }
  }
}

struct WatchInner {
  backend: WatchBackend,
  state: WatchState,
}

impl WatchInner {
  fn ensure_watch(&mut self, dir: &InternedPath, mode: RecursiveMode) -> notify::Result<()> {
    if matches!(self.state.active_watches.get(dir), Some(w) if w.mode == mode) {
      return Ok(());
    }
    self.backend.watch(dir, mode)?;
    let watches = &mut self.state.active_watches;
    watches
      .entry(dir.clone())
      .and_modify(|w| w.mode = mode)
      .or_insert(ActiveWatch { mode, refs: 0 });
    Ok(())
  }

  fn unwatch_zero_refs(&mut self) {
    self.state.active_watches.retain(|dir, w| {
      if w.refs == 0 {
        self.backend.unwatch(dir);
      }
      w.refs > 0
    });
  }
}

pub(crate) struct WatchEventSource {
  mode: WatchBackendMode,
  inner: Mutex<WatchInner>,
  invalidated: Mutex<InvalidatedPaths>,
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
      let watcher = RecommendedWatcher::new(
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
    Self::init_attached(DEFAULT_MODE, WatchBackend::Noop, trigger)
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
      .active_watches
      .iter()
      .map(|(p, w)| (p.clone(), w.mode))
      .collect()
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
    let dirty = collect_dirty(&inner.state, &path_accessor, invalidated);
    let plans = plan_dirty_targets(&path_accessor, &dirty);
    let result = match self.mode {
      WatchBackendMode::NonRecursivePerDir => sync_non_recursive(&mut inner, plans),
      WatchBackendMode::RecursiveRoots => sync_recursive_roots(&mut inner, plans),
    };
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
    let res = install_context_subdirs(&mut self.lock_inner(), dirs);
    self.finish_context_install(res)
  }

  pub(crate) fn unwatch_context_subdirs(&self, dirs: &[InternedPath]) {
    if self.mode != WatchBackendMode::NonRecursivePerDir || dirs.is_empty() {
      return;
    }
    remove_context_subdirs(&mut self.lock_inner(), dirs);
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
    let state_subdirs = &inner.state.context_subdirs;
    let to_add: Vec<_> = desired_norm.difference(state_subdirs).cloned().collect();
    let to_remove: Vec<_> = state_subdirs.difference(&desired_norm).cloned().collect();
    let res = install_context_subdirs(&mut inner, &to_add);
    if res.is_ok() {
      for dir in to_remove {
        inner.state.context_subdirs.remove(&dir);
        inner.state.adjust_ref(&dir, -1);
      }
      inner.unwatch_zero_refs();
    }
    drop(inner);
    self.finish_context_install(res)
  }

  /// Advances or retreats dynamic anchors on `"rspack-fs-event-filter"`.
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
    for (target, old_anchor) in affected {
      let Some((new_anchor, _, recheck, _)) =
        find_existing_directory(target.clone(), &mut res, &mut syms)
      else {
        continue;
      };
      if recheck {
        inner.state.symlink_dependent_paths.insert(target.clone());
      }
      if new_anchor == old_anchor {
        continue;
      }
      if let Err(err) = inner.ensure_watch(&new_anchor, RecursiveMode::NonRecursive) {
        tracing::warn!(target: "rspack_watcher::watch_event_source", path = ?new_anchor, "failed to advance anchor: {err:?}");
        watch_failed = true;
        continue;
      }
      let st = &mut inner.state;
      st.adjust_ref(&new_anchor, 1);
      st.adjust_ref(&old_anchor, -1);
      st.subscription_targets
        .insert(target.clone(), Some(new_anchor.clone()));
      st.set_anchor(&target, &new_anchor);
    }
    inner.unwatch_zero_refs();
    drop(inner);
    if watch_failed {
      self.invalidate_all();
    }
  }
}

fn collect_affected_anchors(
  anchor_children: &InternedPathMap<InternedPathSet>,
  norm: &InternedPath,
) -> Vec<(InternedPath, InternedPath)> {
  let mut affected = Vec::new();
  let np = norm.as_path();
  for (anchor, targets) in anchor_children {
    let is_anc = np.starts_with(anchor.as_path());
    if is_anc || anchor.as_path().starts_with(np) {
      for t in targets
        .iter()
        .filter(|t| !is_anc || t.as_path().starts_with(np))
      {
        affected.push((t.clone(), anchor.clone()));
      }
    }
  }
  affected
}

fn is_registered(path_accessor: &PathAccessor<'_>, path: &InternedPath) -> bool {
  path_accessor.files().0.contains(path)
    || path_accessor.directories().0.contains(path)
    || path_accessor.missing().0.contains(path)
}

fn collect_dirty(
  state: &WatchState,
  accessor: &PathAccessor<'_>,
  invalidated: InvalidatedPaths,
) -> InternedPathSet {
  let mut dirty = state.symlink_dependent_paths.clone();
  let targets = &state.subscription_targets;
  for (_, added, removed) in [accessor.files(), accessor.directories(), accessor.missing()] {
    dirty.extend(added.iter().map(|p| p.clone()));
    for p in removed.iter() {
      if !is_registered(accessor, &p) && targets.contains_key(&*p) {
        dirty.insert(p.clone());
      }
    }
  }
  if invalidated.all {
    dirty.extend(accessor.all());
    dirty.extend(targets.keys().cloned());
  } else if !invalidated.paths.is_empty() {
    let inv = &invalidated.paths;
    let has_inv = |p: &InternedPath| p.ancestors().any(|a| inv.contains(&InternedPath::from(a)));
    dirty.extend(accessor.all().filter(&has_inv));
    dirty.extend(targets.keys().filter(|p| has_inv(p)).cloned());
  }
  dirty
}

#[derive(Default)]
struct PlannedTarget {
  dir: Option<InternedPath>,
  recheck: bool,
  anchored: bool,
}

fn plan_dirty_targets(
  path_accessor: &PathAccessor<'_>,
  dirty: &InternedPathSet,
) -> Vec<(InternedPath, Option<PlannedTarget>)> {
  let (mut res, mut syms) = (InternedPathMap::default(), InternedPathMap::default());
  let (dirs_all, missing_all) = (path_accessor.directories().0, path_accessor.missing().0);
  dirty
    .iter()
    .map(|path| {
      let next = is_registered(path_accessor, path).then(|| {
        let track = dirs_all.contains(path) || missing_all.contains(path);
        find_existing_directory(path.clone(), &mut res, &mut syms).map_or_default(
          |(dir, depth, recheck, non_dir_symlink)| PlannedTarget {
            dir: Some(dir),
            recheck: recheck || (non_dir_symlink && track),
            anchored: depth >= 2 || (depth == 1 && track),
          },
        )
      });
      (path.clone(), next)
    })
    .collect()
}

fn ensure_watches<'a>(
  inner: &mut WatchInner,
  dirs: impl IntoIterator<Item = &'a InternedPath>,
  mode: RecursiveMode,
) -> rspack_error::Result<()> {
  for dir in dirs {
    inner
      .ensure_watch(dir, mode)
      .map_err(|e| rspack_error::error!(e.to_string()))?;
  }
  Ok(())
}

fn sync_non_recursive(
  inner: &mut WatchInner,
  plans: Vec<(InternedPath, Option<PlannedTarget>)>,
) -> rspack_error::Result<()> {
  let dirs: InternedPathSet = plans
    .iter()
    .filter_map(|(_, next)| next.as_ref()?.dir.clone())
    .collect();
  ensure_watches(inner, &dirs, RecursiveMode::NonRecursive)?;
  // Phase 2: commit logical state and refcounts only after Phase 1 succeeds.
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
  ensure_watches(inner, &desired_roots, RecursiveMode::Recursive)?;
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
  let adjust = if recursive {
    WatchState::adjust_recursive_ref
  } else {
    WatchState::adjust_ref
  };
  for (path, next) in plans {
    state.symlink_dependent_paths.remove(&path);
    if !recursive {
      state.clear_anchor(&path);
    }
    if let Some(Some(old_dir)) = state.subscription_targets.remove(&path) {
      adjust(state, &old_dir, -1);
    }
    if let Some(target) = next {
      if target.recheck {
        state.symlink_dependent_paths.insert(path.clone());
      }
      if let Some(ref dir) = target.dir {
        adjust(state, dir, 1);
        if !recursive && target.anchored {
          state.set_anchor(&path, dir);
        }
      }
      state.subscription_targets.insert(path, target.dir);
    }
  }
  if let Some(roots) = desired_roots {
    for (root, watch) in &mut state.active_watches {
      watch.refs = usize::from(roots.contains(root));
    }
  }
}

fn compute_recursive_roots(
  dir_refs: &InternedPathMap<usize>,
  dir_deltas: &InternedPathMap<isize>,
) -> InternedPathSet {
  let mut buckets: FxHashMap<PathBuf, PathBuf> = FxHashMap::default();
  let mut add = |dir: &InternedPath| {
    let key = root_bucket_key(dir.as_path());
    buckets
      .entry(key)
      .and_modify(|lca| *lca = lca_two(lca, dir.as_path()))
      .or_insert_with(|| dir.as_path().to_path_buf());
  };
  for (dir, count) in dir_refs {
    if (*count as isize) + dir_deltas.get(dir).copied().unwrap_or(0) > 0 {
      add(dir);
    }
  }
  for (dir, delta) in dir_deltas {
    if !dir_refs.contains_key(dir) && *delta > 0 {
      add(dir);
    }
  }
  buckets
    .into_values()
    .filter_map(|mut lca| {
      while !lca.as_os_str().is_empty() && !os_dir_path(&lca).is_dir() {
        lca = lca.parent()?.to_path_buf();
      }
      (!lca.as_os_str().is_empty()).then(|| normalize_dir_path(&InternedPath::from(lca)))
    })
    .collect()
}

fn install_context_subdirs(
  inner: &mut WatchInner,
  dirs: &[InternedPath],
) -> rspack_error::Result<Vec<InternedPath>> {
  let mut missing = Vec::new();
  for dir in dirs {
    let norm = normalize_dir_path(dir);
    if inner.state.context_subdirs.contains(&norm) {
      continue;
    }
    if let Err(err) = inner.ensure_watch(&norm, RecursiveMode::NonRecursive) {
      if matches!(inner.backend, WatchBackend::Notify(_))
        && matches!(err.kind, notify::ErrorKind::PathNotFound)
      {
        tracing::warn!(target: "rspack_watcher::watch_event_source", path = ?norm, "skip missing context subdir: {err:?}");
        missing.push(norm);
        continue;
      }
      return Err(rspack_error::error!(err.to_string()));
    }
    inner.state.adjust_ref(&norm, 1);
    inner.state.context_subdirs.insert(norm);
  }
  Ok(missing)
}

fn remove_context_subdirs(inner: &mut WatchInner, dirs: &[InternedPath]) {
  let norms: Vec<_> = dirs.iter().map(normalize_dir_path).collect();
  let subdirs = &inner.state.context_subdirs;
  let removed: Vec<_> = subdirs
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
    inner.state.adjust_ref(&p, -1);
  }
  inner.unwatch_zero_refs();
}

fn root_bucket_key(path: &Path) -> PathBuf {
  path
    .components()
    .take_while(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
    .map(|c| c.as_os_str())
    .collect()
}

fn lca_two(a: &Path, b: &Path) -> PathBuf {
  a.components()
    .zip(b.components())
    .take_while(|(ca, cb)| ca == cb)
    .map(|(c, _)| c.as_os_str())
    .collect()
}

fn find_existing_directory(
  path: InternedPath,
  res: &mut InternedPathMap<Option<DirRes>>,
  syms: &mut InternedPathMap<bool>,
) -> Option<DirRes> {
  if let Some(cached) = res.get(&path) {
    return cached.clone();
  }
  let os_path = os_dir_path(&path);
  let meta = os_path.metadata();
  let found = if meta.as_ref().is_ok_and(|m| m.is_dir()) {
    Some((
      normalize_dir_path(&path),
      0,
      has_symlink_ancestor(&path, syms),
      false,
    ))
  } else {
    let non_dir_sym = os_path.is_symlink();
    let unresolved = meta.is_err() && non_dir_sym;
    path
      .parent()
      .and_then(|p| find_existing_directory(p.into(), res, syms))
      .map(|(dir, depth, recheck, p_sym)| {
        (dir, depth + 1, recheck || unresolved || p_sym, non_dir_sym)
      })
  };
  res.insert(path, found.clone());
  found
}

fn has_symlink_ancestor(path: &InternedPath, syms: &mut InternedPathMap<bool>) -> bool {
  if let Some(has_sym) = syms.get(path) {
    return *has_sym;
  }
  let has_sym = os_dir_path(path).is_symlink()
    || path
      .parent()
      .is_some_and(|p| has_symlink_ancestor(&p.into(), syms));
  syms.insert(path.clone(), has_sym);
  has_sym
}

pub(crate) fn handle_event(event: Event, trigger: &Trigger, source: &WatchEventSource) {
  tracing::debug!(target: "rspack_watcher::fs_event", kind = ?event.kind, paths = ?event.paths, "fs_event");
  if event.need_rescan() {
    source.invalidate_all();
  }
  if event.paths.is_empty() {
    return;
  }
  for (index, path) in event.paths.into_iter().map(InternedPath::from).enumerate() {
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
    if !matches!(event.kind, EventKind::Modify(ModifyKind::Data(_))) {
      source.invalidate_path(&path);
    }
    trigger.on_disk_event(&path, kind, appeared);
  }
}
