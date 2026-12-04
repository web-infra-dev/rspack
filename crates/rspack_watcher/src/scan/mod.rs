mod directory;
mod fs;

use std::{collections::VecDeque, path::PathBuf, sync::Arc};

use rspack_paths::{InternedPath, InternedPathSet};

use self::directory::{
  AlreadyScannedChild, DirectoryScanOutcome, DirectoryScanRequest, DiscoveredChild,
  scan_watched_directory,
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

enum ScanAcquire {
  Acquired {
    scan_id: u64,
    nested_watching: bool,
    watched_paths: InternedPathSet,
  },
  Coalesced,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ScanControl {
  Continue,
  Restart,
  Stop,
}

/// Ensures `dw.scanning` is always cleared even if the scanning future is
/// dropped or aborted mid-await.
struct DirectoryScanGuard<'a> {
  manager: &'a WatcherManager,
  norm: &'a InternedPath,
  scan_id: u64,
  active: bool,
}

impl<'a> DirectoryScanGuard<'a> {
  fn new(manager: &'a WatcherManager, norm: &'a InternedPath, scan_id: u64) -> Self {
    Self {
      manager,
      norm,
      scan_id,
      active: true,
    }
  }

  fn disarm(&mut self) {
    self.active = false;
  }
}

impl Drop for DirectoryScanGuard<'_> {
  fn drop(&mut self) {
    if self.active
      && let Some(mut dw) = self.manager.directories.get_mut(self.norm)
    {
      dw.finish_directory_scan(self.scan_id, false);
    }
  }
}

/// Reserved extension point for polling mode (`poll` timers reschedule
/// `scan_directory(initial = false)` from here without OS watchers).
#[inline]
fn on_scan_finished(_dir: &InternedPath) {}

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

pub(super) fn check_scan_control(
  manager: &WatcherManager,
  norm: &InternedPath,
  scan_id: u64,
) -> ScanControl {
  if manager.is_closed() {
    return ScanControl::Stop;
  }
  match manager.directories.get(norm) {
    Some(dw) if dw.matches_scan_id(scan_id) => {
      if dw.scan_again {
        ScanControl::Restart
      } else {
        ScanControl::Continue
      }
    }
    _ => ScanControl::Stop,
  }
}

/// Scans a single `DirectoryWatcher` autonomously via single-level `read_dir` +
/// `lstat`, matching Watchpack's `doScan(initial)` state machine.
#[inline(never)]
pub(crate) async fn scan_directory(
  manager: &Arc<WatcherManager>,
  dir: &InternedPath,
  mut initial: bool,
  ancestry: &[PathBuf],
) -> SingleScanOutput {
  let norm = normalize_dir_path(dir);
  let mut dir_read = false;
  let mut all_events = Vec::new();
  let mut all_children = Vec::new();
  let mut all_already_scanned = Vec::new();
  let mut scan_guard: Option<DirectoryScanGuard<'_>> = None;

  loop {
    if manager.is_closed() {
      break;
    }

    let acquired = {
      let Some(mut dw) = manager.directories.get_mut(&norm) else {
        break;
      };
      let scan_id = if let Some(guard) = scan_guard.as_ref() {
        if !dw.matches_scan_id(guard.scan_id) {
          None
        } else {
          Some(guard.scan_id)
        }
      } else if dw.scanning {
        dw.request_scan_again(initial);
        None
      } else {
        let scan_id = dw.begin_directory_scan();
        scan_guard = Some(DirectoryScanGuard::new(manager, &norm, scan_id));
        Some(scan_id)
      };

      match scan_id {
        Some(scan_id) => {
          let watched_paths = dw
            .watchers
            .keys()
            .filter(|key| *key != &dw.path)
            .cloned()
            .collect();
          ScanAcquire::Acquired {
            scan_id,
            nested_watching: dw.nested_watching,
            watched_paths,
          }
        }
        None => ScanAcquire::Coalesced,
      }
    };

    let (scan_id, nested_watching, watched_paths) = match acquired {
      ScanAcquire::Acquired {
        scan_id,
        nested_watching,
        watched_paths,
      } => (scan_id, nested_watching, watched_paths),
      ScanAcquire::Coalesced => break,
    };

    match scan_watched_directory(
      manager,
      DirectoryScanRequest {
        norm: &norm,
        scan_id,
        initial,
        nested_watching,
        watched_paths,
        ancestry,
      },
    )
    .await
    {
      DirectoryScanOutcome::Done {
        events,
        child_dirs,
        already_scanned_children,
        dir_read: read,
      } => {
        dir_read = read;
        all_events.extend(events);
        all_children.extend(child_dirs);
        all_already_scanned.extend(already_scanned_children);
      }
      DirectoryScanOutcome::Restart => {
        let restarted = manager.directories.get_mut(&norm).is_some_and(|mut dw| {
          if !dw.matches_scan_id(scan_id) || manager.is_closed() {
            return false;
          }
          let next_id = dw.begin_directory_scan();
          if let Some(guard) = scan_guard.as_mut() {
            guard.scan_id = next_id;
          }
          true
        });
        if restarted {
          // Preserve `initial` on early restart just like Watchpack's `doScan(initial)`.
          continue;
        }
        break;
      }
      DirectoryScanOutcome::Stop => break,
    }

    let rerun = manager.directories.get_mut(&norm).and_then(|mut dw| {
      dw.finish_directory_scan(scan_id, !manager.is_closed())
        .map(|(next_id, next_initial)| {
          if let Some(guard) = scan_guard.as_mut() {
            guard.scan_id = next_id;
          }
          next_initial
        })
    });

    if let Some(next_initial) = rerun {
      initial = next_initial;
      continue;
    }
    if let Some(guard) = scan_guard.as_mut() {
      guard.disarm();
    }
    on_scan_finished(&norm);
    break;
  }

  drop(scan_guard);

  SingleScanOutput {
    dir: norm,
    dir_read,
    events: all_events,
    child_dirs: all_children,
    already_scanned_children: all_already_scanned,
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
  let mut visited = InternedPathSet::default();
  let deduped_roots: Vec<InternedPath> = roots
    .into_iter()
    .map(|raw| normalize_dir_path(&raw))
    .filter(|norm| visited.insert(norm.clone()))
    .collect();

  watch_dirs_if_present(watch_hook, &deduped_roots, manager);
  if manager.is_closed() {
    return events;
  }

  const MAX_TREE_SCAN_CONCURRENCY: usize = 8;

  let mut queue: VecDeque<(InternedPath, Vec<PathBuf>, bool)> = deduped_roots
    .into_iter()
    .map(|norm| (norm, Vec::new(), initial))
    .collect();

  while !queue.is_empty() {
    if manager.is_closed() {
      break;
    }
    if queue.len() == 1 {
      let (dir, ancestry, dir_initial) = queue.pop_front().expect("checked len == 1");
      let out = scan_directory(manager, &dir, dir_initial, &ancestry).await;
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
      && let Some((dir, ancestry, dir_initial)) = queue.pop_front()
    {
      let manager = Arc::clone(manager);
      wave.push(tokio::spawn(async move {
        scan_directory(&manager, &dir, dir_initial, &ancestry).await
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
  visited: &mut InternedPathSet,
  events: &mut Vec<ScannedEvent>,
  queue: &mut VecDeque<(InternedPath, Vec<PathBuf>, bool)>,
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
    if !active || !visited.insert(already.dir.clone()) {
      continue;
    }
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
        });
      }
    }
  }
  pending_children.extend(out.child_dirs);

  let active_children: Vec<DiscoveredChild> = pending_children
    .into_iter()
    .filter(|child| {
      manager
        .directories
        .get(&child.dir)
        .is_some_and(|dw| dw.nested_watching)
        && visited.insert(child.dir.clone())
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
      queue.push_back((child.dir, child.ancestry, child.initial));
    }
  }
}
