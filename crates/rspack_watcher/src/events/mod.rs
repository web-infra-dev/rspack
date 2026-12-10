mod associations;
mod recover;
mod remove;

use std::{
  sync::{Arc, Mutex},
  time::{SystemTime, UNIX_EPOCH},
};

use associations::collect_present_associations;
use recover::{
  RecoveryAccumulator, recover_absent_explicit_dirs, recover_reappeared_subtrees, scan_new_subdir,
};
use remove::handle_remove_event;
use rspack_paths::InternedPath;
use rspack_util::time::current_time;

use crate::{
  FsEventKind, ResolvedEvents,
  analyzer::{Analyzer, RecommendedAnalyzer},
  directory_watcher::DirectoryWatcher,
  disk_watcher::DiskWatcher,
  time::{
    FileRecord, ReportedBaseline, disk_mtime, metadata_mtime, mtime_accuracy, mtime_to_millis,
  },
  watcher_manager::{WatcherManager, normalize_dir_path, os_dir_path},
};

pub(super) struct EventTarget<'a> {
  pub(super) path: &'a InternedPath,
  pub(super) norm: InternedPath,
  pub(super) owner: Option<InternedPath>,
}

impl<'a> EventTarget<'a> {
  fn new(path: &'a InternedPath) -> Self {
    Self {
      path,
      norm: normalize_dir_path(path),
      owner: DirectoryWatcher::owner(path),
    }
  }
}

#[derive(Clone, Copy)]
pub(crate) enum EventOrigin {
  Disk { appeared: bool },
  Injected,
  Scan,
}

/// Processes a single file system event directly against `WatcherManager`'s
/// `DirectoryWatcher` graph.
///
/// Hot-path guarantee: on live file edits (`lstat` succeeds), performs ZERO
/// ancestor `lstat` calls and updates only the direct owning `DirectoryWatcher`
/// plus in-memory parent context links.
#[inline(never)]
pub(crate) async fn process_watch_event(
  manager: &Arc<WatcherManager>,
  analyzer: &Arc<RecommendedAnalyzer>,
  path: &InternedPath,
  kind: FsEventKind,
  origin: EventOrigin,
  disk_watcher: Option<&Arc<Mutex<DiskWatcher>>>,
) -> Option<ResolvedEvents> {
  let appeared = matches!(origin, EventOrigin::Disk { appeared: true })
    || (matches!(origin, EventOrigin::Injected) && kind == FsEventKind::Create);

  let target = EventTarget::new(path);
  if !matches!(origin, EventOrigin::Scan) && manager.is_ignored_path(target.path.as_ref()).await {
    return None;
  }

  if matches!(origin, EventOrigin::Disk { .. }) && !is_relevant_disk_event(manager, &target) {
    return None;
  }

  let explicit_remove = kind == FsEventKind::Remove && !matches!(origin, EventOrigin::Disk { .. });
  let initial_missing = explicit_remove && matches!(origin, EventOrigin::Scan);
  let lstat = std::fs::symlink_metadata(os_dir_path(target.path).as_ref()).ok();
  let exists = lstat.is_some();
  let dangling_explicit_dir = initial_missing
    && lstat
      .as_ref()
      .is_some_and(|meta| meta.file_type().is_symlink())
    && !os_dir_path(&target.norm).is_dir()
    && manager
      .directories
      .get(&target.norm)
      .is_some_and(|dw| dw.has_explicit_directory_sub());
  let effective_kind = match kind {
    FsEventKind::Change | FsEventKind::Create if !exists => FsEventKind::Remove,
    FsEventKind::Remove if exists && !dangling_explicit_dir => FsEventKind::Change,
    other => other,
  };

  let replaced_on_disk = kind == FsEventKind::Remove && exists && !dangling_explicit_dir;
  let now = current_time();

  if effective_kind == FsEventKind::Remove {
    if matches!(origin, EventOrigin::Scan)
      && kind != FsEventKind::Remove
      && manager.is_ignored_path(target.path.as_ref()).await
    {
      return None;
    }
    return handle_remove_event(
      manager,
      analyzer,
      target.path,
      &target.norm,
      target.owner.as_ref(),
      initial_missing,
      matches!(origin, EventOrigin::Scan),
      now,
    );
  }

  // `effective_kind` is `Change` or `Create` and `lstat` succeeded (`Some(meta)`).
  let meta = lstat.expect("exists is true");
  let is_symlink = meta.file_type().is_symlink();
  let is_dir = meta.is_dir();
  let effective_dir = is_dir || (is_symlink && os_dir_path(target.path).is_dir());
  let lstat_mtime = metadata_mtime(&meta);

  if explicit_remove && let Some(owner_dir) = &target.owner {
    let is_scan = matches!(origin, EventOrigin::Scan);
    manager.update_watcher(owner_dir, |dw| {
      if is_scan {
        dw.clear_file(target.path, FileRecord::clear_absent);
      } else {
        dw.clear_file(target.path, |rec| {
          rec.time = None;
          rec.reported = ReportedBaseline::Unknown;
        });
      }
    });
  }

  let (should_proceed, needs_new_subdir_scan) = update_present_entry(
    manager,
    target.path,
    &target.norm,
    target.owner.as_ref(),
    is_dir,
    is_symlink,
    &meta,
    lstat_mtime,
    origin,
    appeared,
  );
  if !should_proceed {
    return None;
  }

  let mut recovery = RecoveryAccumulator::default();
  if needs_new_subdir_scan {
    scan_new_subdir(manager, &target.norm, disk_watcher, &mut recovery).await;
  }
  if effective_dir {
    recover_absent_explicit_dirs(manager, &target.norm, disk_watcher, &mut recovery).await;
    if (appeared || replaced_on_disk) && !is_symlink {
      recover_reappeared_subtrees(
        manager,
        &target.norm,
        needs_new_subdir_scan,
        disk_watcher,
        &mut recovery,
      )
      .await;
    }
  }

  let mut assoc = collect_present_associations(
    manager,
    target.path,
    &target.norm,
    is_dir,
    is_symlink,
    effective_kind,
    (!matches!(origin, EventOrigin::Scan)).then_some(now),
  );
  assoc.dependencies.extend(recovery.dependencies);

  if matches!(origin, EventOrigin::Scan) {
    analyzer.invalidate_path(target.path);
    for dep in &assoc.dependencies {
      analyzer.invalidate_path(&dep.path);
    }
  }

  (!assoc.dependencies.is_empty() || !recovery.recovered.is_empty()).then(|| ResolvedEvents {
    dependencies: assoc.dependencies,
    raw: assoc.raw,
    recovered: recovery.recovered.into_vec(),
    context_removal: None,
  })
}

fn is_relevant_disk_event(manager: &WatcherManager, target: &EventTarget<'_>) -> bool {
  if !manager.absent_dws.is_empty() || manager.directories.contains_key(&target.norm) {
    return true;
  }
  if let Some(owner_dir) = target.owner.as_ref()
    && let Some(dw) = manager.directories.get(owner_dir)
    && (dw.nested_watching
      || dw.entry_subscribers().has_file_or_missing(target.path)
      || dw.has_parent_watch_target(&target.norm)
      || dw.directories.contains(&target.norm)
      || dw.files.contains_key(target.path)
      || !dw.scan().is_initial())
  {
    return true;
  }
  for ancestor_path in target.path.ancestors().skip(1) {
    let ancestor = normalize_dir_path(&InternedPath::from(ancestor_path));
    if manager
      .directories
      .get(&ancestor)
      .is_some_and(|dw| dw.is_active_directory())
    {
      return true;
    }
    if let Some(ancestor_owner) = DirectoryWatcher::owner(&ancestor)
      && manager
        .directories
        .get(&ancestor_owner)
        .is_some_and(|dw| dw.entry_subscribers().has_missing(&ancestor))
    {
      return true;
    }
  }
  // Allow moves/removals of an unwatched ancestor directory containing a DW in O(1).
  manager.has_descendant_dw(&target.norm)
}

#[allow(clippy::too_many_arguments)]
fn update_present_entry(
  manager: &Arc<WatcherManager>,
  path: &InternedPath,
  norm: &InternedPath,
  owner: Option<&InternedPath>,
  is_dir: bool,
  is_symlink: bool,
  meta: &std::fs::Metadata,
  mtime: Option<SystemTime>,
  origin: EventOrigin,
  appeared: bool,
) -> (bool, bool) {
  let Some(owner_dir) = owner else {
    if is_dir
      && manager
        .directories
        .get(norm)
        .is_some_and(|dw| dw.has_explicit_directory_sub())
      && let Some(current_mtime) = mtime
    {
      mtime_accuracy(current_mtime);
    }
    return (true, false);
  };

  let already_explicit_dir = is_dir
    && manager
      .directories
      .get(norm)
      .is_some_and(|dw| dw.has_explicit_directory_sub());
  if already_explicit_dir && let Some(current_mtime) = mtime {
    mtime_accuracy(current_mtime);
  }

  let mut was_dir_now_file = false;
  let mut need_record_new_dir = false;
  let mut should_proceed = true;

  if let Some(mut dw) = manager.directories.get_mut(owner_dir) {
    let is_watched_path = dw.entry_subscribers().has_file_or_missing(path);
    let is_nested = dw.nested_watching;
    if is_dir
      && (is_watched_path || is_nested)
      && let Some(current_mtime) = mtime
    {
      mtime_accuracy(current_mtime);
    }

    // 1. Watched file/missing deduplication & baseline advance.
    let watched_mtime = if !manager.follow_symlinks && is_watched_path && !is_dir && is_symlink {
      disk_mtime(path).or(mtime)
    } else {
      mtime
    };
    if is_watched_path
      && !matches!(origin, EventOrigin::Scan)
      && let Some(current_mtime) = watched_mtime
    {
      let mtime_ms = mtime_to_millis(current_mtime);
      let present = if is_dir {
        ReportedBaseline::Directory(Some(current_mtime))
      } else {
        ReportedBaseline::Present(current_mtime)
      };
      let aged = mtime_ms.saturating_add(mtime_accuracy(current_mtime)) < current_time();
      let existing_reported = dw
        .files
        .get(path)
        .map_or(ReportedBaseline::Unknown, |rec| rec.reported);
      let scanned_file_baseline = !is_dir
        && !(appeared && !dw.entry_subscribers().has_file(path))
        && dw
          .files
          .get(path)
          .is_some_and(|rec| rec.time.is_some_and(|t| t.mtime == current_mtime));
      let matches_baseline = existing_reported == present
        || (is_dir && existing_reported == ReportedBaseline::Present(current_mtime))
        || scanned_file_baseline;
      if aged && matches_baseline {
        dw.scan_mut().record_live_update(path);
        should_proceed = false;
      } else {
        dw.record_reported_present(path, current_mtime, is_dir);
        dw.scan_mut().record_live_update(path);
      }
    }

    if should_proceed {
      if !is_dir {
        let followed_dir_symlink = is_symlink
          && manager.follow_symlinks
          && dw.directories.contains(norm)
          && os_dir_path(norm).is_dir();
        if !followed_dir_symlink && dw.remove_subdir(norm) {
          was_dir_now_file = true;
        }
        if !followed_dir_symlink {
          if !is_watched_path && !matches!(origin, EventOrigin::Scan) {
            let initial = dw.scan().is_initial();
            if let Some(current_mtime) = mtime
              && !dw.set_file_time(path, current_mtime, initial, false)
            {
              should_proceed = false;
            }
          } else if matches!(origin, EventOrigin::Scan)
            && let Some(current_mtime) = mtime
          {
            dw.set_file_time(path, current_mtime, true, true);
          }
          if should_proceed {
            dw.record_context_file_if_nested(path);
            dw.scan_mut().record_live_update(path);
          }
        }
        // Keep symlink target mtime up to date if this is an explicit directory symlink.
        if should_proceed
          && !is_watched_path
          && dw.has_parent_watch_target(norm)
          && let Some(current_mtime) = mtime
        {
          dw.set_file_time(norm, current_mtime, false, false);
        }
      } else if !dw.directories.contains(norm) && !already_explicit_dir {
        if is_nested {
          need_record_new_dir = true;
        } else {
          let birthtime = meta
            .created()
            .or_else(|_| meta.modified())
            .unwrap_or(UNIX_EPOCH);
          dw.set_directory(norm, birthtime, mtime, false);
          dw.scan_mut().record_live_update(norm);
        }
      }
    }
  }

  if !should_proceed {
    return (false, false);
  }

  if was_dir_now_file {
    manager.handle_directory_not_dir(norm);
  }

  if need_record_new_dir {
    let birthtime = meta
      .created()
      .or_else(|_| meta.modified())
      .unwrap_or(UNIX_EPOCH);
    let added = manager.record_discovered_directory(norm, birthtime, mtime, false);
    return (true, added);
  }

  (true, false)
}
