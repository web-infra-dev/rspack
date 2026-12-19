use std::{sync::Arc, time::UNIX_EPOCH};

use rspack_paths::{InternedPath, InternedPathSet};

use super::associations::{
  PresentPathKind, UniqueEvents, collect_present_associations, collect_scanned_discoveries,
};
use crate::{
  EventBatch, FsEvent, FsEventKind,
  event_source::SharedEventSource,
  paths::{normalize_dir_path, os_dir_path, owner_path},
  scan::{DirWatchHook, scan_directory_tree},
  time::metadata_mtime,
  watcher_manager::WatcherManager,
};

#[derive(Default)]
pub(super) struct RecoveryAccumulator {
  pub(super) recovered: UniqueEvents,
  pub(super) dependencies: EventBatch,
}

impl RecoveryAccumulator {
  fn record_scanned(&mut self, manager: &WatcherManager, scanned: EventBatch) {
    collect_scanned_discoveries(
      manager,
      scanned,
      &mut self.recovered,
      &mut self.dependencies,
    );
  }

  fn record_reappeared_entries(&mut self, manager: &WatcherManager, scanned: EventBatch) {
    for ev in scanned {
      let ev_kind = if ev.kind == FsEventKind::Change
        && owner_path(&ev.path)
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
        self.recovered.extend(assoc.raw);
        self.dependencies.extend(assoc.dependencies);
      }
    }
  }
}

pub(super) async fn scan_new_subdir(
  manager: &Arc<WatcherManager>,
  norm: &InternedPath,
  event_source: Option<&SharedEventSource>,
  acc: &mut RecoveryAccumulator,
) {
  let watch_hook = event_source.map(|es| es.as_ref() as &dyn DirWatchHook);
  let scanned = scan_directory_tree(manager, vec![norm.clone()], false, watch_hook).await;
  acc.record_scanned(manager, scanned);
}

/// Recover any absent explicit directories at or below `norm` (e.g. parent
/// directory moved back into place, or explicit directory symlink appeared).
/// O(1) when `absent_dws` is empty.
pub(super) async fn recover_absent_explicit_dirs(
  manager: &Arc<WatcherManager>,
  norm: &InternedPath,
  event_source: Option<&SharedEventSource>,
  acc: &mut RecoveryAccumulator,
) {
  if manager.absent_dws.is_empty() {
    return;
  }
  let recovered_dirs: Vec<InternedPath> = manager
    .absent_dws
    .iter()
    .filter(|entry| {
      let candidate = entry.key();
      (*candidate == *norm || candidate.starts_with(norm)) && os_dir_path(candidate).is_dir()
    })
    .map(|entry| entry.key().clone())
    .collect();
  for dir in recovered_dirs {
    if manager.is_closed() {
      break;
    }
    if !reattach_absent_explicit_dir(manager, &dir) {
      continue;
    }
    let watch_hook = event_source.map(|es| es.as_ref() as &dyn DirWatchHook);
    let scanned = scan_directory_tree(manager, vec![dir], false, watch_hook).await;
    acc.record_scanned(manager, scanned);
  }
}

/// Retry watching and scanning directories whose previous scan failed while
/// remaining on disk (such as `EACCES` on a `0o111` directory or a child under
/// a `0o600` ancestor) when a live event arrives on the directory or an ancestor.
/// O(1) when `unreadable_dws` is empty.
pub(super) async fn recover_unreadable_directories(
  manager: &Arc<WatcherManager>,
  norm: &InternedPath,
  event_source: Option<&SharedEventSource>,
  acc: &mut RecoveryAccumulator,
) {
  if manager.unreadable_dws.is_empty() {
    return;
  }
  let unreadable_dirs: Vec<InternedPath> = manager
    .unreadable_dws
    .iter()
    .filter(|entry| {
      let candidate = entry.key();
      *candidate == *norm || candidate.starts_with(norm)
    })
    .map(|entry| entry.key().clone())
    .collect();
  for dir in unreadable_dirs {
    if manager.is_closed() {
      break;
    }
    let Some(is_nested) = manager
      .directories
      .get(&dir)
      .filter(|dw| !dw.exists_on_disk && (dw.nested_watching || dw.has_any_subscriber()))
      .map(|dw| dw.nested_watching)
    else {
      manager.unreadable_dws.remove(&dir);
      continue;
    };
    let watch_hook = event_source.map(|es| es.as_ref() as &dyn DirWatchHook);
    let scanned = scan_directory_tree(manager, vec![dir], false, watch_hook).await;
    if is_nested {
      acc.record_scanned(manager, scanned);
    } else {
      acc.record_reappeared_entries(manager, scanned);
    }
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
    && let Some(parent) = owner_path(dir)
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
  !(dir_is_symlink && !manager.attach_symlink_parent_watch(dir, true))
}

/// If a directory moved or appeared into place, recover watched non-nested
/// and nested directories below it by re-scanning their entries.
pub(super) async fn recover_reappeared_subtrees(
  manager: &Arc<WatcherManager>,
  norm: &InternedPath,
  already_scanned_new_subdir: bool,
  replaced_on_disk: bool,
  event_source: Option<&SharedEventSource>,
  acc: &mut RecoveryAccumulator,
) {
  let aliased_parent = manager.follow_symlinks
    && manager
      .directories
      .get(norm)
      .is_some_and(|dw| dw.entry_subscribers().aliased_files().next().is_some());
  // Keep the old snapshot for removals. A replacement can preserve a file's
  // mtime, in which case the scan records neither a removal nor a change.
  let recover_replaced_files = |scanned: &mut EventBatch, nested: bool| {
    if aliased_parent
      && replaced_on_disk
      && let Some(dw) = manager.directories.get(norm)
      && dw.nested_watching == nested
    {
      let reported: InternedPathSet = scanned.iter().map(|ev| ev.path.clone()).collect();
      for path in dw.entry_subscribers().aliased_files() {
        if !reported.contains(path) && dw.files.get(path).is_some_and(|rec| rec.time.is_some()) {
          scanned.push(FsEvent::new(path.clone(), FsEventKind::Change));
        }
      }
    }
  };
  let candidate_dirs: Vec<InternedPath> = manager
    .directories
    .iter()
    .filter(|entry| {
      let dw = entry.value();
      !dw.nested_watching
        && dw.has_any_subscriber()
        && (dw.path == *norm || dw.path.starts_with(norm))
    })
    .map(|entry| entry.key().clone())
    .collect();
  if !candidate_dirs.is_empty() {
    if aliased_parent
      && candidate_dirs.contains(norm)
      && let Some(event_source) = event_source
    {
      DirWatchHook::watch_dirs(event_source.as_ref(), std::slice::from_ref(norm));
    }
    let mut scanned = scan_directory_tree(manager, candidate_dirs, false, None).await;
    recover_replaced_files(&mut scanned, false);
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
      let watch_hook = event_source.map(|es| es.as_ref() as &dyn DirWatchHook);
      let mut scanned = scan_directory_tree(manager, nested_candidates, false, watch_hook).await;
      recover_replaced_files(&mut scanned, true);
      acc.record_scanned(manager, scanned);
    }
  }
}
