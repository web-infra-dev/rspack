use std::{
  collections::VecDeque,
  sync::{Arc, Mutex},
  time::UNIX_EPOCH,
};

use rspack_paths::{InternedPath, InternedPathMap};

use super::associations::{
  PresentPathKind, UniqueEvents, collect_present_associations, collect_scanned_discoveries,
};
use crate::{
  EventBatch, FsEventKind,
  directory_watcher::DirectoryWatcher,
  disk_watcher::DiskWatcher,
  scan::{DirWatchHook, ScannedEvent, scan_directory_tree},
  time::metadata_mtime,
  watcher_manager::{WatcherManager, normalize_dir_path, os_dir_path},
};

const MAX_DIR_ARM_ATTEMPTS: usize = 8;

#[derive(Default)]
pub(super) struct RecoveryAccumulator {
  pub(super) recovered: UniqueEvents,
  pub(super) dependencies: EventBatch,
}

impl RecoveryAccumulator {
  fn record_scanned(&mut self, manager: &WatcherManager, scanned: Vec<ScannedEvent>) {
    collect_scanned_discoveries(
      manager,
      scanned,
      &mut self.recovered,
      &mut self.dependencies,
    );
  }

  fn record_reappeared_entries(&mut self, manager: &WatcherManager, scanned: Vec<ScannedEvent>) {
    for ev in scanned {
      let ev_kind = if ev.kind == FsEventKind::Change
        && DirectoryWatcher::owner(&ev.path)
          .and_then(|owner_dir| manager.directories.get(&owner_dir))
          .is_some_and(|dw| {
            dw.entry_subscribers().has_missing(&ev.path)
              && !dw.entry_subscribers().has_file(&ev.path)
          }) {
        FsEventKind::Create
      } else {
        ev.kind
      };
      let assoc = collect_present_associations(
        manager,
        &ev.path,
        &normalize_dir_path(&ev.path),
        PresentPathKind::FILE,
        ev_kind,
        None,
      );
      if !assoc.dependencies.is_empty() {
        for raw_ev in assoc.raw {
          self.recovered.push(raw_ev.path, raw_ev.kind);
        }
        self.dependencies.extend(assoc.dependencies);
      }
    }
  }
}

/// Scans a newly discovered direct child directory of a `nested_watching`
/// parent and collects any discovered files/subdirectories.
pub(super) async fn scan_new_subdir(
  manager: &Arc<WatcherManager>,
  norm: &InternedPath,
  disk_watcher: Option<&Arc<Mutex<DiskWatcher>>>,
  acc: &mut RecoveryAccumulator,
) {
  let watch_hook = disk_watcher.map(|dw| dw.as_ref() as &dyn DirWatchHook);
  let scanned = scan_directory_tree(manager, vec![norm.clone()], false, watch_hook).await;
  acc.record_scanned(manager, scanned);
}

fn reattach_absent_explicit_dir(
  manager: &WatcherManager,
  dir: &InternedPath,
  watch_hook: Option<&dyn DirWatchHook>,
) -> bool {
  let still_explicit = manager
    .directories
    .get(dir)
    .is_some_and(|dw| dw.has_explicit_directory_sub());
  if !still_explicit {
    return false;
  }
  manager.absent_dws.remove(dir);
  let dir_lstat = std::fs::symlink_metadata(os_dir_path(dir).as_ref()).ok();
  let dir_is_symlink = dir_lstat
    .as_ref()
    .is_some_and(|meta| meta.file_type().is_symlink());
  let mut linked_parent = None;
  if !dir_is_symlink
    && let Some(parent) = DirectoryWatcher::owner(dir)
    && let Some(mut parent_dw) = manager.directories.get_mut(&parent)
    && parent_dw.nested_watching
  {
    let birthtime = dir_lstat
      .as_ref()
      .and_then(|meta| meta.created().or_else(|_| meta.modified()).ok())
      .unwrap_or(UNIX_EPOCH);
    let mtime = dir_lstat.as_ref().and_then(metadata_mtime);
    parent_dw.set_directory(dir, birthtime, mtime, false);
    parent_dw.scan_mut().record_live_update(dir);
    linked_parent = Some(parent);
  }
  if let Some(mut dw) = manager.directories.get_mut(dir) {
    if let Some(parent) = linked_parent {
      dw.attach_parent_context(parent);
    } else {
      dw.mark_exists_on_disk(true);
    }
  } else {
    return false;
  }
  if dir_is_symlink {
    if !manager.attach_symlink_parent_watch(dir, true) {
      return false;
    }
    if let Some(parent) = DirectoryWatcher::owner(dir)
      && let Some(hook) = watch_hook
    {
      hook.watch_dir(&parent);
    }
  }
  true
}

fn try_arm_dir(dir: &InternedPath, watch_hook: Option<&dyn DirWatchHook>) -> bool {
  match watch_hook {
    Some(hook) => hook.watch_dir(dir),
    None => os_dir_path(dir).is_dir(),
  }
}

fn fallback_arm_delegated_ancestor(
  manager: &WatcherManager,
  dir: &InternedPath,
  watch_hook: Option<&dyn DirWatchHook>,
) {
  let Some(mut cur) = manager.attach_absent_parent_watch(dir) else {
    return;
  };
  loop {
    if try_arm_dir(&cur, watch_hook) {
      if let Some(mut dw) = manager.directories.get_mut(&cur) {
        dw.mark_exists_on_disk(true);
      }
      return;
    }
    let Some(parent) = manager.attach_absent_parent_watch(&cur) else {
      return;
    };
    cur = parent;
  }
}

/// Unified Watchpack-style DW parent-delegation state machine:
/// - If a directory exists and its OS watch arms cleanly, detach its absent
///   parent delegation (releasing any now-unowned carrier watches), scan it
///   when `allow_scan` is set, and probe its own `parent_watch_targets`
///   (filtered by `is_ignored_path`) to wake delegated children.
/// - If a directory does not exist, fails to arm (`ENOENT`), or vanishes
///   before its scan finishes, delegate it to its parent DW and ensure the
///   parent DW is armed and checks for concurrent reappearance.
async fn arm_or_delegate_dirs(
  manager: &Arc<WatcherManager>,
  initial_dirs: Vec<InternedPath>,
  allow_scan: bool,
  skip_scan_for: Option<&InternedPath>,
  watch_hook: Option<&dyn DirWatchHook>,
  mut acc: Option<&mut RecoveryAccumulator>,
) {
  let mut queue: VecDeque<InternedPath> = initial_dirs.into_iter().collect();
  let mut attempts: InternedPathMap<usize> = InternedPathMap::default();

  while let Some(dir) = queue.pop_front() {
    if manager.is_closed() {
      break;
    }
    if !manager.directories.contains_key(&dir) {
      continue;
    }
    let attempt = attempts.entry(dir.clone()).or_default();
    if *attempt >= MAX_DIR_ARM_ATTEMPTS {
      fallback_arm_delegated_ancestor(manager, &dir, watch_hook);
      continue;
    }
    *attempt += 1;

    if !try_arm_dir(&dir, watch_hook) {
      let Some(parent) = manager.attach_absent_parent_watch(&dir) else {
        continue;
      };
      let parent_active = manager
        .directories
        .get(&parent)
        .is_some_and(|dw| dw.exists_on_disk && !dw.is_delegated_to_parent());
      if !parent_active || !try_arm_dir(&parent, watch_hook) {
        queue.push_back(parent);
      } else if os_dir_path(&dir).is_dir() && !manager.is_ignored_path(dir.as_ref()).await {
        // Parent is already watching; recheck in case `dir` appeared while delegating.
        queue.push_back(dir);
      }
      continue;
    }

    let detached_absent = manager.directories.get_mut(&dir).is_some_and(|mut dw| {
      dw.mark_exists_on_disk(true);
      dw.clear_absent_parent_watch()
    });
    if detached_absent {
      let pruned = manager.detach_parent_watch(&dir);
      if let Some(hook) = watch_hook {
        hook.unwatch_dirs(&pruned);
      }
    }

    let mut scanned_self = false;
    if allow_scan && skip_scan_for != Some(&dir) {
      if manager.absent_dws.contains(&dir) {
        if reattach_absent_explicit_dir(manager, &dir, watch_hook) {
          let scanned = scan_directory_tree(manager, vec![dir.clone()], false, watch_hook).await;
          if let Some(acc) = acc.as_deref_mut() {
            acc.record_scanned(manager, scanned);
          }
          scanned_self = true;
        }
      } else {
        if manager
          .directories
          .get(&dir)
          .is_some_and(|dw| dw.has_explicit_directory_sub() && !dw.has_symlink_parent_watch())
          && os_dir_path(&dir).is_symlink()
          && manager.attach_symlink_parent_watch(&dir, true)
          && let Some(parent) = DirectoryWatcher::owner(&dir)
          && let Some(hook) = watch_hook
        {
          hook.watch_dir(&parent);
        }
        let scan_mode = manager.directories.get(&dir).and_then(|dw| {
          if dw.nested_watching {
            Some(true)
          } else if dw.has_any_subscriber() {
            Some(false)
          } else {
            None
          }
        });
        if let Some(is_nested) = scan_mode {
          let scanned = scan_directory_tree(manager, vec![dir.clone()], false, watch_hook).await;
          if let Some(acc) = acc.as_deref_mut() {
            if is_nested {
              acc.record_scanned(manager, scanned);
            } else {
              acc.record_reappeared_entries(manager, scanned);
            }
          }
          scanned_self = true;
        }
      }
      if scanned_self
        && manager
          .directories
          .get(&dir)
          .is_some_and(|dw| !dw.exists_on_disk && dw.has_any_owner())
      {
        // Directory disappeared between arming its watch and reading it.
        queue.push_back(dir);
        continue;
      }
    }

    let child_targets = manager
      .directories
      .get(&dir)
      .map_or_default(|dw| dw.parent_watch_targets());
    for child in child_targets {
      if manager.is_closed() {
        break;
      }
      let is_absent_child = manager
        .directories
        .get(&child)
        .is_some_and(|dw| dw.is_delegated_to_parent());
      if !is_absent_child {
        continue;
      }
      if os_dir_path(&child).is_dir() && !manager.is_ignored_path(child.as_ref()).await {
        queue.push_back(child);
      }
    }

    if !scanned_self && !os_dir_path(&dir).is_dir() {
      // Directory vanished right after arming its OS watch.
      queue.push_back(dir);
    }
  }
}

/// Wakes a delegated child directory (or a directory replaced on disk) when
/// its parent directory observes it appear.
pub(super) async fn wake_present_dir(
  manager: &Arc<WatcherManager>,
  norm: &InternedPath,
  owner: Option<&InternedPath>,
  replaced_or_reappeared: bool,
  already_scanned: bool,
  disk_watcher: Option<&Arc<Mutex<DiskWatcher>>>,
  acc: &mut RecoveryAccumulator,
) {
  let is_parent_watch_target = owner.is_some_and(|parent| {
    manager
      .directories
      .get(parent)
      .is_some_and(|dw| dw.has_parent_watch_target(norm))
  });
  let needs_wake = if is_parent_watch_target {
    manager
      .directories
      .get(norm)
      .is_some_and(|dw| dw.is_delegated_to_parent() || !dw.exists_on_disk)
  } else {
    replaced_or_reappeared && manager.directories.contains_key(norm)
  };
  if !needs_wake {
    return;
  }
  let watch_hook = disk_watcher.map(|dw| dw.as_ref() as &dyn DirWatchHook);
  let skip_scan_for = already_scanned.then_some(norm);
  arm_or_delegate_dirs(
    manager,
    vec![norm.clone()],
    true,
    skip_scan_for,
    watch_hook,
    Some(acc),
  )
  .await;
}

/// Re-arms or delegates retained directories after a removal event, and
/// releases OS watches for any subdirectories pruned during removal.
pub(super) async fn rearm_removed_dirs(
  manager: &Arc<WatcherManager>,
  retained_dirs: Vec<InternedPath>,
  pruned_dirs: Vec<InternedPath>,
  is_scan: bool,
  disk_watcher: Option<&Arc<Mutex<DiskWatcher>>>,
  acc: &mut RecoveryAccumulator,
) {
  let watch_hook = disk_watcher.map(|dw| dw.as_ref() as &dyn DirWatchHook);
  if let Some(hook) = watch_hook {
    hook.unwatch_dirs(&pruned_dirs);
  }
  if retained_dirs.is_empty() {
    return;
  }
  arm_or_delegate_dirs(
    manager,
    retained_dirs,
    !is_scan,
    None,
    watch_hook,
    Some(acc),
  )
  .await;
}

/// Closes the initial-watch race window on directory-watch platforms:
/// after `disk_watcher.watch` arms the carrier ancestors of newly added absent
/// directories, probe each carrier's `parent_watch_targets` (respecting
/// `is_ignored_path`) and step any concurrently created children forward.
pub(crate) async fn reconcile_delegation_carriers(
  manager: &Arc<WatcherManager>,
  disk_watcher: &Arc<Mutex<DiskWatcher>>,
  carriers: Vec<InternedPath>,
  dirs_to_scan: &mut Vec<InternedPath>,
) {
  let watch_hook: &dyn DirWatchHook = disk_watcher.as_ref();
  arm_or_delegate_dirs(manager, carriers, false, None, Some(watch_hook), None).await;
  // Drop any newly queued dir that stayed delegated behind an ignored
  // intermediate ancestor so the initial scan does not read/watch inside it.
  dirs_to_scan.retain(|dir| {
    let still_delegated = manager
      .directories
      .get(dir)
      .is_some_and(|dw| dw.is_delegated_to_parent());
    !still_delegated || !os_dir_path(dir).is_dir()
  });
}

/// Delegates any initial scan roots that vanished right after `disk_watcher.watch`
/// (before their initial `read_dir` ran) so their parent DW observes recovery.
pub(crate) async fn delegate_unreadable_initial_dirs(
  manager: &Arc<WatcherManager>,
  disk_watcher: &Arc<Mutex<DiskWatcher>>,
  dirs: Vec<InternedPath>,
) {
  let watch_hook: &dyn DirWatchHook = disk_watcher.as_ref();
  arm_or_delegate_dirs(manager, dirs, false, None, Some(watch_hook), None).await;
}
