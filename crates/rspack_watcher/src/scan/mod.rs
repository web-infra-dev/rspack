mod apply;
mod directory;
mod fs;
mod targets;

use std::{collections::VecDeque, path::PathBuf, sync::Arc};

use rspack_paths::{InternedPath, InternedPathSet};
use rspack_util::time::current_time;
#[allow(unused_imports)]
pub(crate) use targets::{scan_added_targets, scan_recovered_targets};
use tokio::sync::Notify;

use self::{
  directory::{DirectoryScanOutcome, DirectoryScanRequest, scan_watched_directory},
  targets::{WatchedTarget, collect_watched_targets, scan_target_list},
};
use crate::{
  FsEventKind,
  directory_watcher::DirectoryWatcher,
  time::ReportedBaseline,
  watcher_manager::{WatcherManager, normalize_dir_path},
};

/// Hook invoked by [`scan_directory_tree`] to arm OS watches on active context
/// directories before their scan runs.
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
  pub(crate) child_dirs: Vec<(InternedPath, Vec<PathBuf>)>,
}

enum ScanAcquire {
  Acquired {
    scan_id: u64,
    watched_dir: bool,
    watched_paths: InternedPathSet,
    targets: Vec<WatchedTarget>,
    has_explicit_dir: bool,
    effective_since: Option<u64>,
  },
  Busy(Option<Arc<Notify>>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ScanControl {
  Continue,
  Restart,
  Stop,
}

enum ScanFinish {
  Rerun(bool),
  Done(Option<Arc<Notify>>),
}

/// Ensures `dw.scanning` is always cleared and waiters notified even if the
/// scanning future is dropped or aborted mid-await.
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
    if self.active {
      finish_scan_flag(self.manager, self.norm, self.scan_id);
    }
  }
}

/// Reserved extension point for polling mode (`poll` timers reschedule
/// `scan_directory(initial = false)` from here without OS watchers).
#[inline]
fn on_scan_finished(_dir: &InternedPath) {}

fn watch_active_dirs(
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
  let active_dirs: Vec<InternedPath> = dirs
    .iter()
    .filter(|dir| {
      manager
        .directories
        .get(*dir)
        .is_some_and(|dw| dw.nested_watching)
    })
    .cloned()
    .collect();
  if !active_dirs.is_empty() && !manager.is_closed() {
    hook.watch_dirs(&active_dirs);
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
    Some(dw) if dw.matches_scan_id(scan_id) && dw.nested_watching => {
      if dw.scan_again {
        ScanControl::Restart
      } else {
        ScanControl::Continue
      }
    }
    _ => ScanControl::Stop,
  }
}

pub(super) fn mark_missing_file_target(
  dw: &mut DirectoryWatcher,
  path: InternedPath,
  events: &mut Vec<ScannedEvent>,
) {
  let already_absent = dw
    .files
    .get(&path)
    .is_some_and(|rec| rec.reported == ReportedBaseline::Absent);
  if !already_absent {
    let record = dw.files.entry(path.clone()).or_default();
    record.time = None;
    record.reported = ReportedBaseline::Absent;
    events.push(ScannedEvent {
      path,
      kind: FsEventKind::Remove,
    });
  }
}

fn acquire_scan_state(dw: &mut DirectoryWatcher, changed_since: Option<u64>) -> ScanAcquire {
  if dw.active_target_scans == 0 {
    dw.live_updated_during_scan.clear();
  }
  let watched_dir = dw.nested_watching;
  let (watched_paths, targets) = if watched_dir {
    (
      dw.watchers
        .keys()
        .filter(|key| *key != &dw.path)
        .cloned()
        .collect(),
      Vec::new(),
    )
  } else {
    (
      InternedPathSet::default(),
      collect_watched_targets(dw, None),
    )
  };
  ScanAcquire::Acquired {
    scan_id: dw.scan_id,
    watched_dir,
    watched_paths,
    targets,
    has_explicit_dir: dw.has_explicit_directory_sub(),
    effective_since: changed_since.or_else(|| dw.min_directory_start_time()),
  }
}

/// Scans a single `DirectoryWatcher` autonomously:
/// - `nested_watching == true`: single-level `read_dir` + direct child stat,
///   spawning child `DirectoryWatcher`s for discovered subdirectories.
/// - `nested_watching == false`: NEVER calls `read_dir`; only `lstat`s the
///   explicitly subscribed direct targets in `dw.watchers`.
#[inline(never)]
pub(crate) async fn scan_directory(
  manager: &Arc<WatcherManager>,
  dir: &InternedPath,
  mut initial: bool,
  observed: bool,
  changed_since: Option<u64>,
  ancestry: &[PathBuf],
) -> SingleScanOutput {
  let norm = normalize_dir_path(dir);
  let mut dir_read = false;
  let mut all_events = Vec::new();
  let mut all_children = Vec::new();
  let mut scan_guard: Option<DirectoryScanGuard<'_>> = None;

  loop {
    if manager.is_closed() {
      break;
    }

    let acquired = {
      let Some(mut dw) = manager.directories.get_mut(&norm) else {
        break;
      };
      if let Some(guard) = scan_guard.as_ref() {
        if !dw.matches_scan_id(guard.scan_id) {
          ScanAcquire::Busy(None)
        } else {
          acquire_scan_state(&mut dw, changed_since)
        }
      } else if dw.scanning {
        if initial {
          // Wait for the in-flight scan to finish and then run our own pass
          // with our exact `changed_since` / `observed` parameters.
          ScanAcquire::Busy(Some(Arc::clone(&dw.scan_notify)))
        } else {
          dw.scan_again = true;
          dw.scan_again_initial = false;
          ScanAcquire::Busy(None)
        }
      } else {
        let scan_id = dw.begin_directory_scan();
        scan_guard = Some(DirectoryScanGuard::new(manager, &norm, scan_id));
        acquire_scan_state(&mut dw, changed_since)
      }
    };

    let (scan_id, watched_dir, watched_paths, targets, has_explicit_dir, effective_since) =
      match acquired {
        ScanAcquire::Acquired {
          scan_id,
          watched_dir,
          watched_paths,
          targets,
          has_explicit_dir,
          effective_since,
        } => (
          scan_id,
          watched_dir,
          watched_paths,
          targets,
          has_explicit_dir,
          effective_since,
        ),
        ScanAcquire::Busy(Some(notify)) => {
          let notified = notify.notified();
          tokio::pin!(notified);
          notified.as_mut().enable();
          let still_scanning =
            !manager.is_closed() && manager.directories.get(&norm).is_some_and(|dw| dw.scanning);
          if still_scanning {
            notified.await;
          }
          continue;
        }
        ScanAcquire::Busy(None) => break,
      };

    if watched_dir {
      match scan_watched_directory(
        manager,
        DirectoryScanRequest {
          dir,
          norm: &norm,
          scan_id,
          initial,
          observed,
          changed_since: effective_since,
          has_explicit_dir,
          watched_paths,
          ancestry,
        },
      )
      .await
      {
        DirectoryScanOutcome::Done {
          events,
          child_dirs,
          dir_read: read,
        } => {
          dir_read = read;
          all_events.extend(events);
          all_children.extend(child_dirs);
        }
        DirectoryScanOutcome::Restart => {
          let should_restart = manager.directories.get_mut(&norm).is_some_and(|mut dw| {
            if !dw.matches_scan_id(scan_id) || manager.is_closed() {
              return false;
            }
            let next_id = dw.begin_directory_scan();
            if let Some(guard) = scan_guard.as_mut() {
              guard.scan_id = next_id;
            }
            true
          });
          if should_restart {
            continue;
          }
          break;
        }
        DirectoryScanOutcome::Stop => break,
      }
    } else if !targets.is_empty() {
      dir_read = false;
      let events =
        scan_target_list(manager, &norm, scan_id, &targets, changed_since, initial).await;
      all_events.extend(events);
    } else {
      dir_read = false;
    }

    let finish = manager.directories.get_mut(&norm).map(|mut dw| {
      if !dw.matches_scan_id(scan_id) {
        return ScanFinish::Done(None);
      }
      if dw.scan_again && !manager.is_closed() {
        let next_initial = dw.scan_again_initial;
        let next_id = dw.begin_directory_scan();
        if let Some(guard) = scan_guard.as_mut() {
          guard.scan_id = next_id;
        }
        ScanFinish::Rerun(next_initial)
      } else {
        dw.scanning = false;
        dw.initial_scan = false;
        dw.initial_scan_finished = current_time();
        if dw.active_target_scans == 0 {
          dw.live_updated_during_scan.clear();
        }
        ScanFinish::Done(Some(Arc::clone(&dw.scan_notify)))
      }
    });

    match finish {
      Some(ScanFinish::Rerun(next_initial)) => {
        initial = next_initial;
        continue;
      }
      Some(ScanFinish::Done(notify)) => {
        if let Some(guard) = scan_guard.as_mut() {
          guard.disarm();
        }
        if let Some(notify) = notify {
          notify.notify_waiters();
        }
      }
      None => {
        if let Some(guard) = scan_guard.as_mut() {
          guard.disarm();
        }
      }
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
  }
}

fn finish_scan_flag(manager: &WatcherManager, norm: &InternedPath, scan_id: u64) {
  let notify = manager.directories.get_mut(norm).and_then(|mut dw| {
    if dw.matches_scan_id(scan_id) {
      dw.scanning = false;
      if dw.active_target_scans == 0 {
        dw.live_updated_during_scan.clear();
      }
      Some(Arc::clone(&dw.scan_notify))
    } else {
      None
    }
  });
  if let Some(notify) = notify {
    notify.notify_waiters();
  }
}

/// Drives single-directory scans across a root list and any discovered child
/// directories (`nested_watching == true`) in bounded BFS waves.
#[inline(never)]
pub(crate) async fn scan_directory_tree(
  manager: &Arc<WatcherManager>,
  roots: Vec<InternedPath>,
  initial: bool,
  observed: bool,
  changed_since: Option<u64>,
  watch_hook: Option<&dyn DirWatchHook>,
) -> Vec<ScannedEvent> {
  let mut events = Vec::new();
  let mut visited = InternedPathSet::default();
  let deduped_roots: Vec<(InternedPath, InternedPath)> = roots
    .into_iter()
    .filter_map(|raw| {
      let norm = normalize_dir_path(&raw);
      visited.insert(norm.clone()).then_some((raw, norm))
    })
    .collect();

  let watch_roots: Vec<InternedPath> = deduped_roots.iter().map(|(_, norm)| norm.clone()).collect();
  watch_active_dirs(watch_hook, &watch_roots, manager);
  if manager.is_closed() {
    return events;
  }

  const MAX_TREE_SCAN_CONCURRENCY: usize = 8;

  let mut queue: VecDeque<(InternedPath, Vec<PathBuf>, bool)> = deduped_roots
    .into_iter()
    .map(|(raw, _)| (raw, Vec::new(), observed))
    .collect();

  while !queue.is_empty() {
    if manager.is_closed() {
      break;
    }
    if queue.len() == 1 {
      let (dir, ancestry, dir_observed) = queue.pop_front().expect("checked len == 1");
      let out = scan_directory(
        manager,
        &dir,
        initial,
        dir_observed,
        changed_since,
        &ancestry,
      )
      .await;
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
      && let Some((dir, ancestry, dir_observed)) = queue.pop_front()
    {
      let manager = Arc::clone(manager);
      wave.push(tokio::spawn(async move {
        scan_directory(
          &manager,
          &dir,
          initial,
          dir_observed,
          changed_since,
          &ancestry,
        )
        .await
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
  if out.child_dirs.is_empty() || manager.is_closed() {
    return;
  }
  let active_children: Vec<(InternedPath, Vec<PathBuf>)> = out
    .child_dirs
    .into_iter()
    .filter(|(child_dir, _)| {
      manager
        .directories
        .get(child_dir)
        .is_some_and(|dw| dw.nested_watching)
        && visited.insert(child_dir.clone())
    })
    .collect();
  if active_children.is_empty() {
    return;
  }
  let child_paths: Vec<InternedPath> = active_children.iter().map(|(d, _)| d.clone()).collect();
  watch_active_dirs(watch_hook, &child_paths, manager);
  if manager.is_closed() {
    return;
  }
  for (child_dir, child_ancestry) in active_children {
    if manager
      .directories
      .get(&child_dir)
      .is_some_and(|dw| dw.nested_watching)
    {
      queue.push_back((child_dir, child_ancestry, false));
    }
  }
}
