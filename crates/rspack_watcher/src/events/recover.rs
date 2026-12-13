use std::{sync::Arc, time::UNIX_EPOCH};

use rspack_paths::InternedPath;
use rspack_util::time::current_time;

use super::associations::{
  PresentPathKind, UniqueEvents, collect_present_associations, collect_scanned_discoveries,
};
use crate::{
  EventBatch, FsEventKind, SymlinkWatchTarget,
  directory_watcher::DirectoryWatcher,
  scan::{
    ContextSymlinkTarget, DirWatchHook, ScannedEvent, resolve_context_symlink_in_dir,
    scan_directory_tree,
  },
  time::metadata_mtime,
  watcher_manager::{
    SymlinkParentWatchMode, WatcherManager, nearest_existing_dir, normalize_dir_path, os_dir_path,
  },
};

const MAX_DANGLING_RECOVERY_STEPS: usize = 16;

#[derive(Default)]
pub(super) struct RecoveryAccumulator {
  pub(super) recovered: UniqueEvents,
  pub(super) dependencies: EventBatch,
}

impl RecoveryAccumulator {
  pub(super) fn record_scanned(&mut self, manager: &WatcherManager, scanned: Vec<ScannedEvent>) {
    collect_scanned_discoveries(
      manager,
      scanned,
      &mut self.recovered,
      &mut self.dependencies,
    );
  }

  fn record_discovered_target(
    &mut self,
    manager: &WatcherManager,
    path: &InternedPath,
    is_dir: bool,
  ) {
    let norm = normalize_dir_path(path);
    let assoc = collect_present_associations(
      manager,
      path,
      &norm,
      PresentPathKind::from_is_dir(is_dir),
      FsEventKind::Create,
      Some(current_time()),
    );
    if !assoc.dependencies.is_empty() {
      for raw_ev in assoc.raw {
        self.recovered.push(raw_ev.path, raw_ev.kind);
      }
      self.dependencies.extend(assoc.dependencies);
    }
  }

  fn record_reappeared_entries(&mut self, manager: &WatcherManager, scanned: Vec<ScannedEvent>) {
    for ev in scanned {
      let ev_kind = if ev.kind == FsEventKind::Change
        && DirectoryWatcher::owner(&ev.path)
          .and_then(|owner_dir| manager.directories.get(&owner_dir))
          .is_some_and(|dw| {
            dw.routes().entry_subscribers().has_missing(&ev.path)
              && !dw.routes().entry_subscribers().has_file(&ev.path)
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

pub(super) async fn scan_new_subdirs(
  manager: &Arc<WatcherManager>,
  dirs: Vec<InternedPath>,
  watch_hook: Option<&dyn DirWatchHook>,
  acc: &mut RecoveryAccumulator,
) {
  let scanned = scan_directory_tree(manager, dirs, false, watch_hook).await;
  acc.record_scanned(manager, scanned);
}

/// Advances a `DanglingAncestor` OS watch toward an absent directory `dir` when
/// an intermediate ancestor appears, re-checking after each watch to close
/// `mkdir -p` races. Returns `true` once `dir` exists as a directory on disk.
fn step_absent_dir_watch(dir: &InternedPath, watch_hook: Option<&dyn DirWatchHook>) -> bool {
  let mut last_armed: Option<InternedPath> = None;
  for _ in 0..MAX_DANGLING_RECOVERY_STEPS {
    if os_dir_path(dir).is_dir() {
      return true;
    }
    let Some(hook) = watch_hook else {
      return false;
    };
    let Some(ancestor) = nearest_existing_dir(dir) else {
      return false;
    };
    if last_armed.as_ref() == Some(&ancestor) {
      return false;
    }
    hook.watch_symlink_targets(&[SymlinkWatchTarget::DanglingAncestor(ancestor.clone())]);
    last_armed = Some(ancestor);
  }
  os_dir_path(dir).is_dir()
}

/// Recover any absent explicit directories at or below `norm` (e.g. parent
/// directory moved back into place, or explicit directory symlink appeared).
/// O(1) when `absent_dws` is empty.
pub(super) async fn recover_absent_explicit_dirs(
  manager: &Arc<WatcherManager>,
  norm: &InternedPath,
  watch_hook: Option<&dyn DirWatchHook>,
  acc: &mut RecoveryAccumulator,
) {
  if manager.absent_dws.is_empty() {
    return;
  }
  let candidates: Vec<InternedPath> = manager
    .absent_dws
    .iter()
    .filter(|entry| {
      let candidate = entry.key();
      *candidate == *norm || candidate.starts_with(norm)
    })
    .map(|entry| entry.key().clone())
    .collect();
  for dir in candidates {
    if manager.is_closed() {
      break;
    }
    if !step_absent_dir_watch(&dir, watch_hook) {
      continue;
    }
    if !reattach_absent_explicit_dir(manager, &dir) {
      continue;
    }
    let scanned = scan_directory_tree(manager, vec![dir], false, watch_hook).await;
    acc.record_scanned(manager, scanned);
  }
}

fn reattach_absent_explicit_dir(manager: &WatcherManager, dir: &InternedPath) -> bool {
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
  !(dir_is_symlink
    && !manager.attach_symlink_parent_watch(dir, SymlinkParentWatchMode::RequireExplicit))
}

/// If a directory moved or appeared into place, recover watched non-nested
/// and nested directories below it by re-scanning their entries.
pub(super) async fn recover_reappeared_subtrees(
  manager: &Arc<WatcherManager>,
  norm: &InternedPath,
  already_scanned_new_subdir: bool,
  watch_hook: Option<&dyn DirWatchHook>,
  acc: &mut RecoveryAccumulator,
) {
  let candidate_dirs: Vec<InternedPath> = manager
    .directories
    .iter()
    .filter(|entry| {
      let dw = entry.value();
      !dw.nested_watching
        && dw.routes().has_any_subscriber()
        && (dw.path == *norm || dw.path.starts_with(norm))
    })
    .map(|entry| entry.key().clone())
    .collect();
  let existing_candidates: Vec<InternedPath> = candidate_dirs
    .into_iter()
    .filter(|dir| step_absent_dir_watch(dir, watch_hook))
    .collect();
  if !existing_candidates.is_empty() {
    let scanned = scan_directory_tree(manager, existing_candidates, false, watch_hook).await;
    acc.record_reappeared_entries(manager, scanned);
  }
  if !already_scanned_new_subdir {
    let nested_candidates: Vec<InternedPath> = manager
      .directories
      .iter()
      .filter(|entry| {
        let dw = entry.value();
        dw.nested_watching && (dw.path == *norm || dw.path.starts_with(norm))
      })
      .map(|entry| entry.key().clone())
      .collect();
    if !nested_candidates.is_empty() {
      let scanned = scan_directory_tree(manager, nested_candidates, false, watch_hook).await;
      acc.record_scanned(manager, scanned);
    }
  }
}

/// Recover any dangling external context symlinks whose unresolved target is at
/// or below `norm` (either the target itself appeared, or a missing ancestor
/// appeared so we can advance the OS watch closer to the target).
/// O(1) when `dangling_symlinks` is empty.
pub(super) async fn recover_dangling_context_symlinks(
  manager: &Arc<WatcherManager>,
  norm: &InternedPath,
  watch_hook: Option<&dyn DirWatchHook>,
  acc: &mut RecoveryAccumulator,
) {
  let candidates = manager.collect_dangling_symlinks_at_or_below(norm);
  if candidates.is_empty() {
    return;
  }

  let mut pending_links: Vec<(InternedPath, InternedPath)> = Vec::new();
  for (dangling_target, parent_dir) in candidates {
    let links = manager
      .directories
      .get(&parent_dir)
      .filter(|dw| dw.nested_watching)
      .map_or_default(|dw| dw.routes().dangling_links_for_target(&dangling_target));
    for link_path in links {
      if !pending_links
        .iter()
        .any(|(p, l)| p == &parent_dir && l == &link_path)
      {
        pending_links.push((parent_dir.clone(), link_path));
      }
    }
  }

  for (parent_dir, link_path) in pending_links {
    if manager.is_closed() {
      break;
    }
    recover_single_dangling_symlink(manager, &parent_dir, &link_path, norm, watch_hook, acc).await;
  }
}

async fn recover_single_dangling_symlink(
  manager: &Arc<WatcherManager>,
  parent_dir: &InternedPath,
  link_path: &InternedPath,
  trigger_norm: &InternedPath,
  watch_hook: Option<&dyn DirWatchHook>,
  acc: &mut RecoveryAccumulator,
) {
  let mut last_watched_ancestor: Option<InternedPath> = None;

  for _ in 0..MAX_DANGLING_RECOVERY_STEPS {
    if manager.is_closed() {
      break;
    }
    match resolve_context_symlink_in_dir(parent_dir, link_path) {
      Some(ContextSymlinkTarget::Directory {
        target: target_dir,
        mtime,
      }) => {
        let min_dir_start_time = manager.min_ancestor_dir_start_time(parent_dir);
        let Some((attach, watch_target)) = manager
          .attach_context_dir_symlink(
            parent_dir,
            link_path.clone(),
            &target_dir,
            mtime,
            min_dir_start_time,
          )
          .await
        else {
          return;
        };
        if let Some(hook) = watch_hook {
          hook.watch_symlink_targets(&[watch_target]);
        }
        let mut scan_dirs = Vec::new();
        if attach.was_initial || !attach.prev_exists || attach.rescan_self {
          scan_dirs.push(attach.target_norm.clone());
        }
        if !attach.was_initial && attach.prev_exists {
          if !attach.attach_events.is_empty() {
            let scanned = attach
              .attach_events
              .into_iter()
              .map(|(path, kind)| ScannedEvent { path, kind })
              .collect();
            acc.record_scanned(manager, scanned);
          }
          if !attach.nested_subdirs.is_empty() {
            let (nested_scans, sub_events) = manager.attach_existing_nested_subdirs(
              &attach.target_norm,
              attach.nested_subdirs,
              min_dir_start_time.unwrap_or(0),
            );
            scan_dirs.extend(nested_scans);
            if min_dir_start_time.is_some() && !sub_events.is_empty() {
              let scanned = sub_events
                .into_iter()
                .map(|(path, kind)| ScannedEvent { path, kind })
                .collect();
              acc.record_scanned(manager, scanned);
            }
          }
        }
        if !scan_dirs.is_empty() {
          scan_new_subdirs(manager, scan_dirs, watch_hook, acc).await;
        }
        if attach.target_norm != *trigger_norm {
          acc.record_discovered_target(manager, &attach.target_norm, true);
        }
        return;
      }
      Some(ContextSymlinkTarget::File {
        target: target_file,
        mtime: target_mtime,
      }) => {
        let Some(watch_target) = manager
          .attach_context_file_symlink(
            parent_dir,
            link_path.clone(),
            target_file.clone(),
            target_mtime,
          )
          .await
        else {
          return;
        };
        if let Some(hook) = watch_hook {
          hook.watch_symlink_targets(&[watch_target]);
        }
        if normalize_dir_path(&target_file) != *trigger_norm {
          acc.record_discovered_target(manager, &target_file, false);
        }
        return;
      }
      Some(ContextSymlinkTarget::Dangling { target }) => {
        let watch_target = manager
          .attach_context_dangling_symlink(parent_dir, link_path.clone(), target)
          .await;
        let Some(SymlinkWatchTarget::DanglingAncestor(ancestor)) = watch_target else {
          return;
        };
        if last_watched_ancestor.as_ref() == Some(&ancestor) {
          return;
        }
        if let Some(hook) = watch_hook {
          hook.watch_symlink_targets(&[SymlinkWatchTarget::DanglingAncestor(ancestor.clone())]);
        }
        last_watched_ancestor = Some(ancestor);
      }
      None => {
        manager.detach_symlink_forward(parent_dir, link_path);
        return;
      }
    }
  }
}
