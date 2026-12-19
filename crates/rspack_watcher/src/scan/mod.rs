mod directory;
mod fs;
pub(crate) mod pipeline;
pub(crate) mod scheduler;
mod state;

use std::sync::Arc;

use rspack_paths::{InternedPath, InternedPathMap, Utf8PathBuf as PathBuf};
#[cfg(feature = "testing")]
use tokio::sync::mpsc;

#[cfg(feature = "testing")]
use self::pipeline::{CancelSignal, ScanCompleted};
pub(crate) use self::{
  directory::{
    AlreadyScannedChild, AppliedScan, PendingScan, apply_scan_completed, try_begin_scan,
  },
  scheduler::ScanScheduler,
  state::{ScanMode, ScanState},
};
use crate::{EventBatch, paths::normalize_dir_path, watcher_manager::WatcherManager};

/// Hook invoked by [`scan_directory_tree`] to arm OS watches on directories
/// before their scan runs.
pub(crate) trait DirWatchHook: Send + Sync {
  fn watch_dirs(&self, dirs: &[InternedPath]);
  fn watch_external(&self, dirs: &[InternedPath]);
}

/// Shared, immutable chain of canonical ancestor directories visited along the
/// current symlink-following branch. Empty (`None`) avoids heap allocation on
/// non-symlink scans, and sibling subdirectories share the same `Arc` slice.
#[derive(Clone, Default)]
pub(crate) struct ScanAncestry(Option<Arc<[PathBuf]>>);

impl ScanAncestry {
  pub(super) fn empty() -> Self {
    Self(None)
  }

  #[cfg(feature = "testing")]
  pub(super) fn from_slice(paths: &[PathBuf]) -> Self {
    if paths.is_empty() {
      Self::empty()
    } else {
      Self(Some(Arc::from(paths)))
    }
  }

  pub(super) fn as_slice(&self) -> &[PathBuf] {
    self.0.as_deref().unwrap_or(&[])
  }

  pub(super) fn pushed(&self, dir: PathBuf) -> Self {
    let prev = self.as_slice();
    let mut next = Vec::with_capacity(prev.len() + 1);
    next.extend(prev.iter().cloned());
    next.push(dir);
    Self(Some(Arc::from(next)))
  }
}

/// Reserved extension point for polling mode (`poll` timers reschedule
/// `scan_directory(initial = false)` from here without OS watchers).
#[inline]
pub(super) fn on_scan_finished(_dir: &InternedPath) {}

#[cfg(feature = "testing")]
struct ActiveScanGuard<'a> {
  manager: &'a WatcherManager,
  active: InternedPathMap<u64>,
}

#[cfg(feature = "testing")]
impl<'a> ActiveScanGuard<'a> {
  fn new(manager: &'a WatcherManager) -> Self {
    Self {
      manager,
      active: InternedPathMap::default(),
    }
  }

  fn insert(&mut self, dir: InternedPath, scan_id: u64) {
    self.active.insert(dir, scan_id);
  }

  fn remove(&mut self, dir: &InternedPath, scan_id: u64) {
    if self.active.get(dir).copied() == Some(scan_id) {
      self.active.remove(dir);
    }
  }
}

#[cfg(feature = "testing")]
impl Drop for ActiveScanGuard<'_> {
  fn drop(&mut self) {
    for (dir, scan_id) in self.active.drain() {
      if let Some(mut dw) = self.manager.directories.get_mut(&dir) {
        dw.scan_mut().finish(scan_id, false);
      }
    }
  }
}

#[cfg(feature = "testing")]
struct ScanRunner<'a> {
  manager: &'a WatcherManager,
  scheduler: ScanScheduler,
  completed_rx: mpsc::UnboundedReceiver<ScanCompleted>,
  cancel: CancelSignal,
  active_scans: ActiveScanGuard<'a>,
}

#[cfg(feature = "testing")]
impl<'a> ScanRunner<'a> {
  fn new(manager: &'a WatcherManager) -> Self {
    let cancel = manager.cancel_signal();
    let (completed_tx, completed_rx) = mpsc::unbounded_channel();
    let scheduler = ScanScheduler::new(
      Arc::clone(&manager.ignored),
      manager.follow_symlinks,
      cancel.clone(),
      Arc::new(move |completed| {
        let _ = completed_tx.send(completed);
      }),
    );
    Self {
      manager,
      scheduler,
      completed_rx,
      cancel,
      active_scans: ActiveScanGuard::new(manager),
    }
  }

  fn enqueue(&mut self, dir: InternedPath, mode: ScanMode, ancestry: ScanAncestry) {
    if let Some(req) = try_begin_scan(self.manager, dir, mode, ancestry) {
      self.active_scans.insert(req.dir.clone(), req.scan_id);
      self.scheduler.enqueue(req);
    }
  }

  async fn drive(
    mut self,
    watch_hook: Option<&dyn DirWatchHook>,
    mut on_applied: impl FnMut(&mut Self, InternedPath, AppliedScan),
  ) {
    while !self.scheduler.is_idle() {
      if self.manager.is_closed() {
        self.scheduler.clear();
        break;
      }
      let completed = tokio::select! {
        biased;
        _ = self.cancel.cancelled() => {
          self.scheduler.clear();
          break;
        }
        msg = self.completed_rx.recv() => match msg {
          Some(completed) => completed,
          None => break,
        },
      };
      self.scheduler.on_finished(completed.scan_id);
      self.active_scans.remove(&completed.dir, completed.scan_id);
      let dir = completed.dir.clone();
      let Some(mut applied) = apply_scan_completed(self.manager, completed, watch_hook) else {
        continue;
      };
      if let Some(restart_req) = applied.restart.take() {
        self
          .active_scans
          .insert(restart_req.dir.clone(), restart_req.scan_id);
        self.scheduler.enqueue(restart_req);
      }
      if self.manager.is_closed() {
        self.scheduler.clear();
        break;
      }
      on_applied(&mut self, dir, applied);
    }
  }
}

/// Scans a single `DirectoryWatcher` autonomously via single-level `read_dir` +
/// `lstat`, matching Watchpack's `doScan(initial)` state machine.
#[cfg(feature = "testing")]
#[inline(never)]
pub(crate) async fn scan_directory(
  manager: &Arc<WatcherManager>,
  dir: &InternedPath,
  initial: bool,
  ancestry: &[PathBuf],
) -> (EventBatch, Vec<InternedPath>) {
  let mut runner = ScanRunner::new(manager);
  runner.enqueue(
    normalize_dir_path(dir),
    ScanMode::from_initial(initial),
    ScanAncestry::from_slice(ancestry),
  );
  let mut events = Vec::new();
  let mut child_dirs = Vec::new();
  runner
    .drive(None, |_, _, applied| {
      events.extend(applied.events);
      child_dirs.extend(applied.child_dirs.into_iter().map(|child| child.dir));
    })
    .await;
  (events, child_dirs)
}

/// Drives single-directory scans across a root list and any discovered child
/// directories (`nested_watching == true`) using bounded-concurrency scheduling.
#[cfg(feature = "testing")]
#[inline(never)]
pub(crate) async fn scan_directory_tree(
  manager: &Arc<WatcherManager>,
  roots: Vec<InternedPath>,
  initial: bool,
  watch_hook: Option<&dyn DirWatchHook>,
) -> EventBatch {
  let mut runner = ScanRunner::new(manager);
  let mut scanner = TreeScanner::default();
  if !scanner.seed_roots(
    manager,
    watch_hook,
    roots,
    initial,
    &mut |dir, mode, ancestry| {
      runner.enqueue(dir, mode, ancestry);
    },
  ) {
    return scanner.events;
  }
  runner
    .drive(watch_hook, |runner, dir, applied| {
      scanner.ingest_applied(manager, watch_hook, dir, applied, &mut |d, m, a| {
        runner.enqueue(d, m, a);
      });
    })
    .await;
  scanner.events
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VisitState {
  /// Queued as a non-nested root; may still be expanded if later promoted to nested.
  Shallow,
  /// Already queued or expanded as a nested directory.
  Nested,
}

impl VisitState {
  fn from_nested(nested: bool) -> Self {
    if nested { Self::Nested } else { Self::Shallow }
  }
}

#[derive(Default)]
pub(crate) struct TreeScanner {
  visited: InternedPathMap<VisitState>,
  pub(crate) events: EventBatch,
}

impl TreeScanner {
  fn is_nested_active(manager: &WatcherManager, dir: &InternedPath) -> bool {
    manager
      .directories
      .get(dir)
      .is_some_and(|dw| dw.nested_watching)
  }

  fn try_claim_nested(&mut self, dir: &InternedPath) -> bool {
    if self.visited.get(dir).copied() == Some(VisitState::Nested) {
      return false;
    }
    self.visited.insert(dir.clone(), VisitState::Nested);
    true
  }

  fn watch_dirs_if_present(
    manager: &WatcherManager,
    watch_hook: Option<&dyn DirWatchHook>,
    dirs: &[InternedPath],
  ) {
    let Some(hook) = watch_hook else {
      return;
    };
    if dirs.is_empty() || manager.is_closed() {
      return;
    }
    let present_dirs: Vec<InternedPath> = dirs
      .iter()
      .filter(|dir| manager.directories.contains_key(*dir))
      .cloned()
      .collect();
    if !present_dirs.is_empty() && !manager.is_closed() {
      hook.watch_dirs(&present_dirs);
    }
  }

  pub(crate) fn seed_roots(
    &mut self,
    manager: &WatcherManager,
    watch_hook: Option<&dyn DirWatchHook>,
    roots: Vec<InternedPath>,
    initial: bool,
    enqueue: &mut dyn FnMut(InternedPath, ScanMode, ScanAncestry),
  ) -> bool {
    let mut deduped_roots = Vec::with_capacity(roots.len());
    for raw in roots {
      let norm = normalize_dir_path(&raw);
      if !self.visited.contains_key(&norm) {
        let state = VisitState::from_nested(Self::is_nested_active(manager, &norm));
        self.visited.insert(norm.clone(), state);
        deduped_roots.push(norm);
      }
    }

    Self::watch_dirs_if_present(manager, watch_hook, &deduped_roots);
    if manager.is_closed() {
      return false;
    }

    let mode = ScanMode::from_initial(initial);
    for dir in deduped_roots {
      enqueue(dir, mode, ScanAncestry::empty());
    }
    true
  }

  pub(crate) fn ingest_applied(
    &mut self,
    manager: &WatcherManager,
    watch_hook: Option<&dyn DirWatchHook>,
    dir: InternedPath,
    applied: AppliedScan,
    enqueue: &mut dyn FnMut(InternedPath, ScanMode, ScanAncestry),
  ) {
    if applied.unreadable_gone {
      self.visited.remove(&dir);
    }
    self.events.extend(applied.events);
    let mut pending_children = Vec::new();
    self.expand_already_scanned(
      manager,
      applied.already_scanned_children,
      &mut pending_children,
    );
    pending_children.extend(applied.child_dirs);
    self.watch_and_enqueue(manager, watch_hook, pending_children, enqueue);
  }

  fn expand_already_scanned(
    &mut self,
    manager: &WatcherManager,
    children: Vec<AlreadyScannedChild>,
    pending_children: &mut Vec<PendingScan>,
  ) {
    for already in children {
      if !Self::is_nested_active(manager, &already.dir) || !self.try_claim_nested(&already.dir) {
        continue;
      }
      self.events.extend(already.attach_events);
      if !already.nested_subdirs.is_empty() {
        let (sub_dirs_to_scan, sub_events) = manager.attach_existing_nested_subdirs(
          &already.dir,
          already.nested_subdirs,
          already.min_dir_start_time,
        );
        self.events.extend(sub_events);
        for sub_dir in sub_dirs_to_scan {
          pending_children.push(PendingScan {
            dir: sub_dir,
            ancestry: already.ancestry.clone(),
            initial: true,
          });
        }
      }
    }
  }

  fn watch_and_enqueue(
    &mut self,
    manager: &WatcherManager,
    watch_hook: Option<&dyn DirWatchHook>,
    pending_children: Vec<PendingScan>,
    enqueue: &mut dyn FnMut(InternedPath, ScanMode, ScanAncestry),
  ) {
    let active_children: Vec<PendingScan> = pending_children
      .into_iter()
      .filter(|child| {
        Self::is_nested_active(manager, &child.dir) && self.try_claim_nested(&child.dir)
      })
      .collect();
    if active_children.is_empty() {
      return;
    }

    if watch_hook.is_some() {
      let child_paths: Vec<InternedPath> = active_children.iter().map(|c| c.dir.clone()).collect();
      Self::watch_dirs_if_present(manager, watch_hook, &child_paths);
      if manager.is_closed() {
        return;
      }
    }

    for child in active_children {
      if Self::is_nested_active(manager, &child.dir) {
        enqueue(
          child.dir,
          ScanMode::from_initial(child.initial),
          child.ancestry,
        );
      }
    }
  }
}
