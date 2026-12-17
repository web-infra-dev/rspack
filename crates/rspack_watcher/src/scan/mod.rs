mod directory;
mod fs;
pub(crate) use fs::{ContextLink, resolve_context_link};
mod task;

use std::{collections::VecDeque, sync::Arc};

use rspack_paths::{InternedPath, InternedPathMap, Utf8PathBuf as PathBuf};

use self::{directory::AlreadyScannedChild, task::ScanTask};
use crate::{
  FsEventKind,
  watcher_manager::{WatcherManager, normalize_dir_path},
};

const MAX_TREE_SCAN_CONCURRENCY: usize = 8;

/// Hook invoked by [`scan_directory_tree`] to arm OS watches on directories
/// before their scan runs.
pub(crate) trait DirWatchHook: Send + Sync {
  fn watch_dirs(&self, dirs: &[InternedPath]);
  fn watch_directory_links(&self, links: &crate::directory_links::DirectoryLinkIndex);
  fn watch_external(&self, dirs: &[InternedPath]);
}

#[derive(Debug, Clone)]
pub(crate) struct ScannedEvent {
  pub(crate) path: InternedPath,
  pub(crate) kind: FsEventKind,
}

/// Shared, immutable chain of canonical ancestor directories visited along the
/// current symlink-following branch. Empty (`None`) avoids heap allocation on
/// non-symlink scans, and sibling subdirectories share the same `Arc` slice.
#[derive(Clone, Default)]
pub(super) struct ScanAncestry(Option<Arc<[PathBuf]>>);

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

/// Single queued directory scan unit shared between `directory.rs` discovery
/// and `TreeScanner`'s BFS work queue.
pub(crate) struct PendingScan {
  pub(crate) dir: InternedPath,
  pub(super) ancestry: ScanAncestry,
  pub(super) initial: bool,
}

pub(crate) struct SingleScanOutput {
  pub(crate) dir: InternedPath,
  pub(crate) dir_read: bool,
  pub(crate) events: Vec<ScannedEvent>,
  pub(crate) child_dirs: Vec<PendingScan>,
  pub(crate) already_scanned_children: Vec<AlreadyScannedChild>,
}

impl SingleScanOutput {
  pub(super) fn empty(dir: InternedPath) -> Self {
    Self {
      dir,
      dir_read: false,
      events: Vec::new(),
      child_dirs: Vec::new(),
      already_scanned_children: Vec::new(),
    }
  }

  pub(super) fn record_round(
    &mut self,
    dir_read: bool,
    events: Vec<ScannedEvent>,
    child_dirs: Vec<PendingScan>,
    already_scanned_children: Vec<AlreadyScannedChild>,
  ) {
    self.dir_read = dir_read;
    self.events.extend(events);
    self.child_dirs.extend(child_dirs);
    self
      .already_scanned_children
      .extend(already_scanned_children);
  }
}

/// Reserved extension point for polling mode (`poll` timers reschedule
/// `scan_directory(initial = false)` from here without OS watchers).
#[inline]
pub(super) fn on_scan_finished(_dir: &InternedPath) {}

/// Scans a single `DirectoryWatcher` autonomously via single-level `read_dir` +
/// `lstat`, matching Watchpack's `doScan(initial)` state machine.
#[cfg(feature = "testing")]
#[inline(never)]
pub(crate) async fn scan_directory(
  manager: &Arc<WatcherManager>,
  dir: &InternedPath,
  initial: bool,
  ancestry: &[PathBuf],
) -> SingleScanOutput {
  scan_directory_with_ancestry(manager, dir, initial, ScanAncestry::from_slice(ancestry)).await
}

async fn scan_directory_with_ancestry(
  manager: &Arc<WatcherManager>,
  dir: &InternedPath,
  initial: bool,
  ancestry: ScanAncestry,
) -> SingleScanOutput {
  let norm = normalize_dir_path(dir);
  match ScanTask::request(manager, norm.clone(), initial) {
    Some(task) => task.run(&ancestry).await,
    None => SingleScanOutput::empty(norm),
  }
}

/// Drives single-directory scans across a root list and any discovered child
/// directories (`nested_watching == true`) in bounded BFS waves.
#[inline(never)]
pub(crate) async fn scan_directory_tree(
  manager: &Arc<WatcherManager>,
  roots: Vec<InternedPath>,
  initial: bool,
  watch_hook: Option<&dyn DirWatchHook>,
) -> Vec<ScannedEvent> {
  let mut scanner = TreeScanner::new(manager, watch_hook);
  if !scanner.seed_roots(roots, initial) {
    return scanner.events;
  }
  scanner.run().await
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
  queue: VecDeque<PendingScan>,
  events: Vec<ScannedEvent>,
}

impl<'a> TreeScanner<'a> {
  fn new(manager: &'a Arc<WatcherManager>, watch_hook: Option<&'a dyn DirWatchHook>) -> Self {
    Self {
      manager,
      watch_hook,
      visited: InternedPathMap::default(),
      queue: VecDeque::new(),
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
    let mut present_dirs = Vec::with_capacity(dirs.len());
    let mut has_links = false;
    for dir in dirs {
      let Some(is_link) = self
        .manager
        .directories
        .get(dir)
        .map(|dw| dw.directory_link.is_some())
      else {
        continue;
      };
      if is_link {
        has_links = true;
      } else if !self.manager.covered_by_directory_link(dir) {
        present_dirs.push(dir.clone());
      }
    }
    if has_links && !self.manager.is_closed() {
      hook.watch_directory_links(&self.manager.directory_links);
    }
    if !present_dirs.is_empty() && !self.manager.is_closed() {
      hook.watch_dirs(&present_dirs);
    }
  }

  fn seed_roots(&mut self, roots: Vec<InternedPath>, initial: bool) -> bool {
    let mut deduped_roots = Vec::with_capacity(roots.len());
    for raw in roots {
      let norm = normalize_dir_path(&raw);
      if !self.visited.contains_key(&norm) {
        let state = VisitState::from_nested(self.is_nested_active(&norm));
        self.visited.insert(norm.clone(), state);
        deduped_roots.push(norm);
      }
    }

    self.watch_dirs_if_present(&deduped_roots);
    if self.manager.is_closed() {
      return false;
    }

    self
      .queue
      .extend(deduped_roots.into_iter().map(|dir| PendingScan {
        dir,
        ancestry: ScanAncestry::empty(),
        initial,
      }));
    true
  }

  async fn run(mut self) -> Vec<ScannedEvent> {
    while !self.queue.is_empty() {
      if self.manager.is_closed() {
        break;
      }
      if self.queue.len() == 1 {
        let item = self.queue.pop_front().expect("checked len == 1");
        let out =
          scan_directory_with_ancestry(self.manager, &item.dir, item.initial, item.ancestry).await;
        if !out.dir_read {
          self.visited.remove(&out.dir);
        }
        self.ingest_output(out);
        continue;
      }

      let wave_outputs = self.run_wave().await;
      for out in &wave_outputs {
        if !out.dir_read {
          self.visited.remove(&out.dir);
        }
      }
      for out in wave_outputs {
        self.ingest_output(out);
      }
    }

    self.events
  }

  async fn run_wave(&mut self) -> Vec<SingleScanOutput> {
    let mut wave = Vec::with_capacity(MAX_TREE_SCAN_CONCURRENCY);
    while wave.len() < MAX_TREE_SCAN_CONCURRENCY
      && let Some(item) = self.queue.pop_front()
    {
      let manager = Arc::clone(self.manager);
      wave.push(tokio::spawn(async move {
        scan_directory_with_ancestry(&manager, &item.dir, item.initial, item.ancestry).await
      }));
    }
    let mut outputs = Vec::with_capacity(wave.len());
    for handle in wave {
      if self.manager.is_closed() {
        handle.abort();
        continue;
      }
      if let Ok(out) = handle.await {
        outputs.push(out);
      }
    }
    outputs
  }

  fn ingest_output(&mut self, out: SingleScanOutput) {
    if self.manager.follow_symlinks
      && let Some(hook) = self.watch_hook
    {
      let dirs = self
        .manager
        .directories
        .get(&out.dir)
        .and_then(|dw| dw.links.as_ref().map(|links| links.watch_dirs()));
      if let Some(dirs) = dirs {
        hook.watch_external(&dirs);
      }
    }
    self.events.extend(out.events);
    if self.manager.is_closed() {
      return;
    }

    let mut pending_children = Vec::new();
    self.expand_already_scanned(out.already_scanned_children, &mut pending_children);
    pending_children.extend(out.child_dirs);
    self.watch_and_enqueue(pending_children);
  }

  fn expand_already_scanned(
    &mut self,
    children: Vec<AlreadyScannedChild>,
    pending_children: &mut Vec<PendingScan>,
  ) {
    for already in children {
      if !self.is_nested_active(&already.dir) || !self.try_claim_nested(&already.dir) {
        continue;
      }
      self.events.extend(already.attach_events);
      if !already.nested_subdirs.is_empty() {
        let (sub_dirs_to_scan, sub_events) = self.manager.attach_existing_nested_subdirs(
          &already.dir,
          already.nested_subdirs,
          already.min_dir_start_time,
        );
        for (path, kind) in sub_events {
          self.events.push(ScannedEvent { path, kind });
        }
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

  fn watch_and_enqueue(&mut self, pending_children: Vec<PendingScan>) {
    let active_children: Vec<PendingScan> = pending_children
      .into_iter()
      .filter(|child| self.is_nested_active(&child.dir) && self.try_claim_nested(&child.dir))
      .collect();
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
        self.queue.push_back(child);
      }
    }
  }
}
