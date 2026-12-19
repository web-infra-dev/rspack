mod directory;
mod fs;
pub(crate) mod pipeline;
pub(crate) mod scheduler;
mod state;

use std::sync::Arc;

use rspack_paths::{InternedPath, InternedPathMap, Utf8PathBuf as PathBuf};

pub(crate) use self::state::{ScanMode, ScanState};
use self::{
  directory::{
    AlreadyScannedChild, AppliedScan, PendingScan, apply_scan_completed, try_begin_scan,
  },
  scheduler::ScanScheduler,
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
  pub(crate) fn empty() -> Self {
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

  pub(crate) fn pushed(&self, dir: PathBuf) -> Self {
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

struct ActiveScanGuard<'a> {
  manager: &'a WatcherManager,
  active: InternedPathMap<u64>,
}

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

impl Drop for ActiveScanGuard<'_> {
  fn drop(&mut self) {
    for (dir, scan_id) in self.active.drain() {
      if let Some(mut dw) = self.manager.directories.get_mut(&dir) {
        dw.scan_mut().finish(scan_id, false);
      }
    }
  }
}

struct ScanRunner<'a> {
  manager: &'a WatcherManager,
  scheduler: ScanScheduler,
  active_scans: ActiveScanGuard<'a>,
}

impl<'a> ScanRunner<'a> {
  fn new(manager: &'a WatcherManager) -> Self {
    let scheduler = ScanScheduler::new(
      Arc::clone(&manager.ignored),
      manager.follow_symlinks,
      manager.cancel_signal(),
    );
    Self {
      manager,
      scheduler,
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
      let Some(completed) = self.scheduler.next_completed().await else {
        break;
      };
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

pub(crate) struct ScanRoot {
  pub(crate) dir: InternedPath,
  pub(crate) mode: ScanMode,
  pub(crate) ancestry: ScanAncestry,
}

/// Drives single-directory scans across a root list and any discovered child
/// directories (`nested_watching == true`) using bounded-concurrency scheduling.
#[inline(never)]
pub(crate) async fn scan_directory_tree(
  manager: &Arc<WatcherManager>,
  roots: Vec<InternedPath>,
  initial: bool,
  watch_hook: Option<&dyn DirWatchHook>,
) -> EventBatch {
  let mode = ScanMode::from_initial(initial);
  scan_directory_tree_roots(
    manager,
    roots
      .into_iter()
      .map(|dir| ScanRoot {
        dir,
        mode,
        ancestry: ScanAncestry::empty(),
      })
      .collect(),
    watch_hook,
  )
  .await
}

/// Drives single-directory scans across [`ScanRoot`]s with per-root [`ScanMode`]
/// and [`ScanAncestry`], expanding discovered child directories (`nested_watching == true`).
#[inline(never)]
pub(crate) async fn scan_directory_tree_roots(
  manager: &Arc<WatcherManager>,
  roots: Vec<ScanRoot>,
  watch_hook: Option<&dyn DirWatchHook>,
) -> EventBatch {
  let mut runner = ScanRunner::new(manager);
  let mut scanner = TreeScanner::new(manager, watch_hook);
  if !scanner.seed_roots(&mut runner, roots) {
    return scanner.events;
  }
  runner
    .drive(watch_hook, |runner, dir, applied| {
      scanner.ingest_applied(runner, dir, applied);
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

struct TreeScanner<'a> {
  manager: &'a Arc<WatcherManager>,
  watch_hook: Option<&'a dyn DirWatchHook>,
  visited: InternedPathMap<VisitState>,
  events: EventBatch,
}

impl<'a> TreeScanner<'a> {
  fn new(manager: &'a Arc<WatcherManager>, watch_hook: Option<&'a dyn DirWatchHook>) -> Self {
    Self {
      manager,
      watch_hook,
      visited: InternedPathMap::default(),
      events: Vec::new(),
    }
  }

  fn is_nested_active(&self, dir: &InternedPath) -> bool {
    self
      .manager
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

  fn watch_dirs_if_present(&self, dirs: &[InternedPath]) {
    let Some(hook) = self.watch_hook else {
      return;
    };
    if dirs.is_empty() || self.manager.is_closed() {
      return;
    }
    let present_dirs: Vec<InternedPath> = dirs
      .iter()
      .filter(|dir| self.manager.directories.contains_key(*dir))
      .cloned()
      .collect();
    if !present_dirs.is_empty() && !self.manager.is_closed() {
      hook.watch_dirs(&present_dirs);
    }
  }

  fn seed_roots(&mut self, runner: &mut ScanRunner<'a>, roots: Vec<ScanRoot>) -> bool {
    let mut deduped_roots = Vec::with_capacity(roots.len());
    let mut watch_dirs = Vec::with_capacity(roots.len());
    for root in roots {
      let norm = normalize_dir_path(&root.dir);
      if !self.visited.contains_key(&norm) {
        let state = VisitState::from_nested(self.is_nested_active(&norm));
        self.visited.insert(norm.clone(), state);
        watch_dirs.push(norm.clone());
        deduped_roots.push(ScanRoot {
          dir: norm,
          mode: root.mode,
          ancestry: root.ancestry,
        });
      }
    }

    self.watch_dirs_if_present(&watch_dirs);
    if self.manager.is_closed() {
      return false;
    }

    for root in deduped_roots {
      runner.enqueue(root.dir, root.mode, root.ancestry);
    }
    true
  }

  fn ingest_applied(
    &mut self,
    runner: &mut ScanRunner<'a>,
    dir: InternedPath,
    applied: AppliedScan,
  ) {
    if applied.unreadable_gone {
      self.visited.remove(&dir);
    }
    self.events.extend(applied.events);
    let mut pending_children = Vec::new();
    let claimed_children =
      self.expand_already_scanned(applied.already_scanned_children, &mut pending_children);
    pending_children.extend(applied.child_dirs);
    self.watch_and_enqueue(runner, claimed_children, pending_children);
  }

  fn expand_already_scanned(
    &mut self,
    children: Vec<AlreadyScannedChild>,
    pending_children: &mut Vec<PendingScan>,
  ) -> Vec<PendingScan> {
    let mut claimed_children = Vec::new();
    for already in children {
      if !self.is_nested_active(&already.dir) || !self.try_claim_nested(&already.dir) {
        continue;
      }
      self.events.extend(already.attach_events);
      if already.rescan_self_incremental {
        claimed_children.push(PendingScan {
          dir: already.dir.clone(),
          ancestry: already.ancestry.clone(),
          initial: false,
        });
      }
      if !already.nested_subdirs.is_empty() {
        let nested = self.manager.attach_existing_nested_subdirs(
          &already.dir,
          already.nested_subdirs,
          already.min_dir_start_time,
          already.ancestry,
        );
        self.events.extend(nested.events);
        for (sub_dir, ancestry) in nested.initial_dirs_to_scan {
          pending_children.push(PendingScan {
            dir: sub_dir,
            ancestry,
            initial: true,
          });
        }
        for (sub_dir, ancestry) in nested.incremental_dirs_to_rescan {
          pending_children.push(PendingScan {
            dir: sub_dir,
            ancestry,
            initial: false,
          });
        }
      }
    }
    claimed_children
  }

  fn watch_and_enqueue(
    &mut self,
    runner: &mut ScanRunner<'a>,
    mut active_children: Vec<PendingScan>,
    pending_children: Vec<PendingScan>,
  ) {
    active_children.extend(
      pending_children
        .into_iter()
        .filter(|child| self.is_nested_active(&child.dir) && self.try_claim_nested(&child.dir)),
    );
    if active_children.is_empty() {
      return;
    }

    if self.watch_hook.is_some() {
      let child_paths: Vec<InternedPath> = active_children.iter().map(|c| c.dir.clone()).collect();
      self.watch_dirs_if_present(&child_paths);
      if self.manager.is_closed() {
        return;
      }
    }

    for child in active_children {
      if self.is_nested_active(&child.dir) {
        runner.enqueue(
          child.dir,
          ScanMode::from_initial(child.initial),
          child.ancestry,
        );
      }
    }
  }
}
