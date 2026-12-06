mod directory;
mod fs;
mod task;

use std::{collections::VecDeque, path::PathBuf, sync::Arc, time::SystemTime};

use rspack_paths::{InternedPath, InternedPathMap};

use self::{
  directory::{AlreadyScannedChild, DiscoveredChild},
  task::ScanTask,
};
use crate::{
  FsEventKind,
  watcher_manager::{WatcherManager, normalize_dir_path},
};

/// Hook invoked by [`scan_directory_tree`] to arm OS watches on directories
/// before their scan runs.
pub(crate) trait DirWatchHook: Send + Sync {
  fn watch_dirs(&self, dirs: &[InternedPath]);
}

#[derive(Debug, Clone)]
pub(crate) struct ScannedEvent {
  pub(crate) path: InternedPath,
  pub(crate) kind: FsEventKind,
}

pub(crate) struct SingleScanOutput {
  pub(crate) dir: InternedPath,
  pub(crate) dir_read: bool,
  pub(crate) events: Vec<ScannedEvent>,
  pub(crate) child_dirs: Vec<DiscoveredChild>,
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
}

/// Reserved extension point for polling mode (`poll` timers reschedule
/// `scan_directory(initial = false)` from here without OS watchers).
#[inline]
pub(super) fn on_scan_finished(_dir: &InternedPath) {}

fn watch_dirs_if_present(
  hook: Option<&dyn DirWatchHook>,
  dirs: &[InternedPath],
  manager: &WatcherManager,
) {
  let Some(hook) = hook else {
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
  scan_directory_with_mtime(manager, dir, initial, ancestry, None).await
}

#[inline(never)]
async fn scan_directory_with_mtime(
  manager: &Arc<WatcherManager>,
  dir: &InternedPath,
  initial: bool,
  ancestry: &[PathBuf],
  dir_mtime: Option<SystemTime>,
) -> SingleScanOutput {
  let norm = normalize_dir_path(dir);
  match ScanTask::request(manager, norm.clone(), initial) {
    Some(task) => task.run(ancestry, dir_mtime).await,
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
  let mut events = Vec::new();
  let mut visited = InternedPathMap::default();
  let mut deduped_roots = Vec::with_capacity(roots.len());
  for raw in roots {
    let norm = normalize_dir_path(&raw);
    if !visited.contains_key(&norm) {
      let is_nested = manager
        .directories
        .get(&norm)
        .is_some_and(|dw| dw.nested_watching);
      visited.insert(norm.clone(), is_nested);
      deduped_roots.push(norm);
    }
  }

  watch_dirs_if_present(watch_hook, &deduped_roots, manager);
  if manager.is_closed() {
    return events;
  }

  const MAX_TREE_SCAN_CONCURRENCY: usize = 8;

  let mut queue: VecDeque<(InternedPath, Vec<PathBuf>, bool, Option<SystemTime>)> = deduped_roots
    .into_iter()
    .map(|norm| (norm, Vec::new(), initial, None))
    .collect();

  while !queue.is_empty() {
    if manager.is_closed() {
      break;
    }
    if queue.len() == 1 {
      let (dir, ancestry, dir_initial, dir_mtime) = queue.pop_front().expect("checked len == 1");
      let out = scan_directory_with_mtime(manager, &dir, dir_initial, &ancestry, dir_mtime).await;
      if !out.dir_read {
        visited.remove(&out.dir);
      }
      enqueue_discovered_children(
        manager,
        watch_hook,
        out,
        &mut visited,
        &mut events,
        &mut queue,
      );
      continue;
    }

    let mut wave = Vec::with_capacity(MAX_TREE_SCAN_CONCURRENCY);
    while wave.len() < MAX_TREE_SCAN_CONCURRENCY
      && let Some((dir, ancestry, dir_initial, dir_mtime)) = queue.pop_front()
    {
      let manager = Arc::clone(manager);
      wave.push(tokio::spawn(async move {
        scan_directory_with_mtime(&manager, &dir, dir_initial, &ancestry, dir_mtime).await
      }));
    }
    let mut wave_outputs = Vec::with_capacity(wave.len());
    for handle in wave {
      if manager.is_closed() {
        handle.abort();
        continue;
      }
      if let Ok(out) = handle.await {
        wave_outputs.push(out);
      }
    }
    for out in &wave_outputs {
      if !out.dir_read {
        visited.remove(&out.dir);
      }
    }
    for out in wave_outputs {
      enqueue_discovered_children(
        manager,
        watch_hook,
        out,
        &mut visited,
        &mut events,
        &mut queue,
      );
    }
  }

  events
}

fn enqueue_discovered_children(
  manager: &WatcherManager,
  watch_hook: Option<&dyn DirWatchHook>,
  out: SingleScanOutput,
  visited: &mut InternedPathMap<bool>,
  events: &mut Vec<ScannedEvent>,
  queue: &mut VecDeque<(InternedPath, Vec<PathBuf>, bool, Option<SystemTime>)>,
) {
  events.extend(out.events);
  if manager.is_closed() {
    return;
  }

  let mut pending_children = Vec::new();
  for already in out.already_scanned_children {
    let active = manager
      .directories
      .get(&already.dir)
      .is_some_and(|dw| dw.nested_watching);
    if !active || visited.get(&already.dir).copied() == Some(true) {
      continue;
    }
    visited.insert(already.dir.clone(), true);
    events.extend(already.attach_events);
    if !already.nested_subdirs.is_empty() {
      let (sub_dirs_to_scan, sub_events) = manager.attach_existing_nested_subdirs(
        &already.dir,
        already.nested_subdirs,
        already.min_dir_start_time,
      );
      for (path, kind) in sub_events {
        events.push(ScannedEvent { path, kind });
      }
      for sub_dir in sub_dirs_to_scan {
        pending_children.push(DiscoveredChild {
          dir: sub_dir,
          ancestry: already.ancestry.clone(),
          initial: true,
          dir_mtime: None,
        });
      }
    }
  }
  pending_children.extend(out.child_dirs);

  let active_children: Vec<DiscoveredChild> = pending_children
    .into_iter()
    .filter(|child| {
      let active = manager
        .directories
        .get(&child.dir)
        .is_some_and(|dw| dw.nested_watching);
      if active && visited.get(&child.dir).copied() != Some(true) {
        visited.insert(child.dir.clone(), true);
        true
      } else {
        false
      }
    })
    .collect();
  if active_children.is_empty() {
    return;
  }

  let child_paths: Vec<InternedPath> = active_children.iter().map(|c| c.dir.clone()).collect();
  watch_dirs_if_present(watch_hook, &child_paths, manager);
  if manager.is_closed() {
    return;
  }
  for child in active_children {
    if manager
      .directories
      .get(&child.dir)
      .is_some_and(|dw| dw.nested_watching)
    {
      queue.push_back((child.dir, child.ancestry, child.initial, child.dir_mtime));
    }
  }
}
