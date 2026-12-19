use std::time::{SystemTime, UNIX_EPOCH};

use rspack_paths::{InternedPath, InternedPathSet};

use super::associations::{
  PresentPathKind, UniqueEvents, collect_present_associations, collect_scanned_discoveries,
};
use crate::{
  EventBatch, FsEvent, FsEventKind,
  event_source::SharedEventSource,
  paths::{normalize_dir_path, os_dir_path, owner_path},
  scan::DirWatchHook,
  time::metadata_mtime,
  watcher_manager::WatcherManager,
};

#[derive(Default)]
pub(crate) struct RecoveryAccumulator {
  pub(super) recovered: UniqueEvents,
  pub(super) dependencies: EventBatch,
}

impl RecoveryAccumulator {
  pub(crate) fn record_scanned(&mut self, manager: &WatcherManager, scanned: EventBatch) {
    collect_scanned_discoveries(
      manager,
      scanned,
      &mut self.recovered,
      &mut self.dependencies,
    );
  }

  pub(crate) fn record_reappeared_entries(
    &mut self,
    manager: &WatcherManager,
    scanned: EventBatch,
  ) {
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

pub(crate) struct ProbedAbsentDir {
  dir: InternedPath,
  is_symlink: bool,
  birthtime: SystemTime,
  mtime: Option<SystemTime>,
}

pub(crate) struct ReappearedSubtreePlan {
  pub(crate) non_nested: Vec<InternedPath>,
  pub(crate) nested: Vec<InternedPath>,
  pub(crate) aliased_parent: bool,
  pub(crate) replaced_on_disk: bool,
}

/// Collect unreadably-marked directories under `norm` that still need recovery,
/// split into `(nested_dirs, non_nested_dirs)`.
pub(crate) fn collect_unreadable_recovery_dirs(
  manager: &WatcherManager,
  norm: &InternedPath,
) -> (Vec<InternedPath>, Vec<InternedPath>) {
  if manager.unreadable_dws.is_empty() {
    return (Vec::new(), Vec::new());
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
  let mut nested = Vec::new();
  let mut non_nested = Vec::new();
  for dir in unreadable_dirs {
    let Some(is_nested) = manager
      .directories
      .get(&dir)
      .filter(|dw| !dw.exists_on_disk && (dw.nested_watching || dw.has_any_subscriber()))
      .map(|dw| dw.nested_watching)
    else {
      manager.unreadable_dws.remove(&dir);
      continue;
    };
    if is_nested {
      nested.push(dir);
    } else {
      non_nested.push(dir);
    }
  }
  (nested, non_nested)
}

/// Collect absent explicit directories at or below `norm` (pure in-memory).
pub(crate) fn collect_absent_explicit_candidates(
  manager: &WatcherManager,
  norm: &InternedPath,
) -> Vec<InternedPath> {
  if manager.absent_dws.is_empty() {
    return Vec::new();
  }
  manager
    .absent_dws
    .iter()
    .filter(|entry| {
      let candidate = entry.key();
      *candidate == *norm || candidate.starts_with(norm)
    })
    .map(|entry| entry.key().clone())
    .collect()
}

/// Blocking disk probe for absent explicit directory candidates (runs off-actor).
pub(crate) fn probe_absent_candidates(candidates: Vec<InternedPath>) -> Vec<ProbedAbsentDir> {
  let mut probed = Vec::new();
  for dir in candidates {
    let os_path = os_dir_path(&dir);
    if !os_path.is_dir() {
      continue;
    }
    let dir_lstat = std::fs::symlink_metadata(os_path.as_ref()).ok();
    let is_symlink = dir_lstat
      .as_ref()
      .is_some_and(|meta| meta.file_type().is_symlink());
    let birthtime = dir_lstat
      .as_ref()
      .and_then(|meta| meta.created().or_else(|_| meta.modified()).ok())
      .unwrap_or(UNIX_EPOCH);
    let mtime = dir_lstat.as_ref().and_then(metadata_mtime);
    probed.push(ProbedAbsentDir {
      dir,
      is_symlink,
      birthtime,
      mtime,
    });
  }
  probed
}

/// Reattach probed explicit directories in memory and return those ready to scan.
pub(crate) fn reattach_absent_explicit_dirs(
  manager: &WatcherManager,
  probed: Vec<ProbedAbsentDir>,
) -> Vec<InternedPath> {
  let mut ready = Vec::new();
  for item in probed {
    if manager.is_closed() {
      break;
    }
    if reattach_absent_explicit_dir(manager, &item) {
      ready.push(item.dir);
    }
  }
  ready
}

fn reattach_absent_explicit_dir(manager: &WatcherManager, item: &ProbedAbsentDir) -> bool {
  let dir = &item.dir;
  let still_explicit = manager
    .directories
    .get(dir)
    .is_some_and(|dw| dw.has_explicit_directory_sub());
  if !still_explicit {
    return false;
  }
  manager.absent_dws.remove(dir);
  let mut linked_parent = None;
  if !item.is_symlink
    && let Some(parent) = owner_path(dir)
    && let Some(mut parent_dw) = manager.directories.get_mut(&parent)
    && parent_dw.nested_watching
  {
    parent_dw.set_directory(dir, item.birthtime, item.mtime, false);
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
  !(item.is_symlink && !manager.attach_symlink_parent_watch(dir, true))
}

pub(crate) fn plan_reappeared_subtrees(
  manager: &WatcherManager,
  norm: &InternedPath,
  already_scanned_new_subdir: bool,
  replaced_on_disk: bool,
  event_source: Option<&SharedEventSource>,
) -> ReappearedSubtreePlan {
  let aliased_parent = manager.follow_symlinks
    && manager
      .directories
      .get(norm)
      .is_some_and(|dw| dw.entry_subscribers().aliased_files().next().is_some());
  let non_nested: Vec<InternedPath> = manager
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
  if !non_nested.is_empty()
    && aliased_parent
    && non_nested.contains(norm)
    && let Some(event_source) = event_source
  {
    DirWatchHook::watch_dirs(event_source.as_ref(), std::slice::from_ref(norm));
  }
  let nested = if already_scanned_new_subdir {
    Vec::new()
  } else {
    manager
      .directories
      .iter()
      .filter(|entry| {
        let dw = entry.value();
        dw.nested_watching && (dw.path == *norm || dw.path.starts_with(norm))
      })
      .map(|entry| entry.key().clone())
      .collect()
  };
  ReappearedSubtreePlan {
    non_nested,
    nested,
    aliased_parent,
    replaced_on_disk,
  }
}

/// Keep the old snapshot for removals. A replacement can preserve a file's
/// mtime, in which case the scan records neither a removal nor a change.
pub(crate) fn recover_replaced_files(
  manager: &WatcherManager,
  norm: &InternedPath,
  aliased_parent: bool,
  replaced_on_disk: bool,
  scanned: &mut EventBatch,
  nested: bool,
) {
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
}
