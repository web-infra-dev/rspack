use std::{
  sync::{Arc, Mutex},
  time::{SystemTime, UNIX_EPOCH},
};

use rspack_paths::InternedPath;
use rspack_util::time::current_time;

use crate::{
  EventBatch, FsEvent, FsEventKind, ResolvedEvents,
  analyzer::{Analyzer, RecommendedAnalyzer},
  directory_watcher::DirectoryWatcher,
  disk_watcher::DiskWatcher,
  scan::{DirWatchHook, ScannedEvent, scan_directory_tree},
  time::{
    FileRecord, FileTime, ReportedBaseline, disk_mtime, metadata_mtime, mtime_accuracy,
    mtime_to_millis,
  },
  watcher_manager::{WatcherManager, normalize_dir_path, os_dir_path},
};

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

  let norm = normalize_dir_path(path);
  let owner = DirectoryWatcher::owner(path);
  if !matches!(origin, EventOrigin::Scan) && manager.is_ignored_path(path.as_ref()).await {
    return None;
  }

  if matches!(origin, EventOrigin::Disk { .. })
    && !is_relevant_disk_event(manager, path, &norm, owner.as_ref())
  {
    return None;
  }

  let explicit_remove = kind == FsEventKind::Remove && !matches!(origin, EventOrigin::Disk { .. });
  let initial_missing = explicit_remove && matches!(origin, EventOrigin::Scan);
  let lstat = std::fs::symlink_metadata(os_dir_path(path)).ok();
  let exists = lstat.is_some();
  let dangling_explicit_dir = initial_missing
    && lstat
      .as_ref()
      .is_some_and(|meta| meta.file_type().is_symlink())
    && !os_dir_path(&norm).is_dir()
    && manager
      .directories
      .get(&norm)
      .is_some_and(|dw| dw.has_explicit_directory_sub());
  let effective_kind = match kind {
    FsEventKind::Change | FsEventKind::Create if !exists => FsEventKind::Remove,
    FsEventKind::Remove if exists && !dangling_explicit_dir => FsEventKind::Change,
    other => other,
  };

  let replaced_on_disk = kind == FsEventKind::Remove && exists && !dangling_explicit_dir;
  let now = current_time();
  let mut recovered_events: EventBatch = Vec::new();

  if effective_kind == FsEventKind::Remove {
    if matches!(origin, EventOrigin::Scan)
      && kind != FsEventKind::Remove
      && manager.is_ignored_path(path.as_ref()).await
    {
      return None;
    }
    return handle_remove_event(
      manager,
      analyzer,
      path,
      &norm,
      owner.as_ref(),
      initial_missing,
      matches!(origin, EventOrigin::Scan),
      now,
    );
  }

  // `effective_kind` is `Change` or `Create` and `lstat` succeeded (`Some(meta)`).
  let meta = lstat.expect("exists is true");
  let is_symlink = meta.file_type().is_symlink();
  let is_dir = meta.is_dir();
  let effective_dir = is_dir || (is_symlink && os_dir_path(path).is_dir());
  let lstat_mtime = metadata_mtime(&meta);

  if explicit_remove && let Some(owner_dir) = &owner {
    let is_scan = matches!(origin, EventOrigin::Scan);
    manager.update_watcher(owner_dir, |dw| {
      if is_scan {
        dw.clear_file(path, FileRecord::clear_absent);
      } else {
        dw.clear_file(path, |rec| {
          rec.time = None;
          rec.reported = ReportedBaseline::Unknown;
        });
      }
    });
  }

  let (should_proceed, scan_new_subdir) = update_present_entry(
    manager,
    path,
    &norm,
    owner.as_ref(),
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

  let mut extra_associated = Vec::new();

  if scan_new_subdir {
    let watch_hook = disk_watcher.map(|dw| dw.as_ref() as &dyn DirWatchHook);
    let scanned = scan_directory_tree(manager, vec![norm.clone()], false, watch_hook).await;
    collect_scanned_discoveries(
      manager,
      scanned,
      &mut recovered_events,
      &mut extra_associated,
    );
  }

  if effective_dir {
    // Recover any absent explicit directories at or below `norm` (e.g. parent
    // directory moved back into place, or explicit directory symlink appeared).
    // O(1) when `absent_dws` is empty.
    if !manager.absent_dws.is_empty() {
      let recovered_dirs: Vec<InternedPath> = manager
        .absent_dws
        .iter()
        .filter(|entry| {
          let candidate = entry.key();
          (*candidate == norm || candidate.starts_with(&norm)) && os_dir_path(candidate).is_dir()
        })
        .map(|entry| entry.key().clone())
        .collect();
      for dir in recovered_dirs {
        if manager.is_closed() {
          break;
        }
        let still_explicit = manager
          .directories
          .get(&dir)
          .is_some_and(|dw| dw.has_explicit_directory_sub());
        if !still_explicit {
          continue;
        }
        manager.absent_dws.remove(&dir);
        let dir_lstat = std::fs::symlink_metadata(os_dir_path(&dir)).ok();
        let dir_is_symlink = dir_lstat
          .as_ref()
          .is_some_and(|meta| meta.file_type().is_symlink());
        let mut linked_parent = None;
        if !dir_is_symlink
          && let Some(parent) = DirectoryWatcher::owner(&dir)
          && let Some(mut parent_dw) = manager.directories.get_mut(&parent)
          && parent_dw.nested_watching
        {
          let birthtime = dir_lstat
            .as_ref()
            .and_then(|meta| meta.created().or_else(|_| meta.modified()).ok())
            .unwrap_or(UNIX_EPOCH);
          let mtime = dir_lstat.as_ref().and_then(metadata_mtime);
          parent_dw.set_directory(&dir, birthtime, mtime, false);
          parent_dw.record_live_update(&dir);
          linked_parent = Some(parent);
        }
        if let Some(mut dw) = manager.directories.get_mut(&dir) {
          dw.exists_on_disk = true;
          if let Some(parent) = linked_parent {
            dw.parent_context = Some(parent);
            dw.set_nested_watching(true);
          }
        } else {
          continue;
        }
        if dir_is_symlink && !manager.attach_symlink_parent_watch(&dir, true) {
          continue;
        }
        let watch_hook = disk_watcher.map(|dw| dw.as_ref() as &dyn DirWatchHook);
        let scanned = scan_directory_tree(manager, vec![dir.clone()], false, watch_hook).await;
        collect_scanned_discoveries(
          manager,
          scanned,
          &mut recovered_events,
          &mut extra_associated,
        );
      }
    }

    // If a directory moved or appeared into place, recover watched non-nested
    // directories below it by re-scanning their entries.
    if (appeared || replaced_on_disk) && !is_symlink {
      let candidate_dirs: Vec<InternedPath> = manager
        .directories
        .iter()
        .filter(|entry| {
          let dw = entry.value();
          !dw.nested_watching
            && !dw.watchers.is_empty()
            && (dw.path == norm || dw.path.starts_with(&norm))
        })
        .map(|entry| entry.key().clone())
        .collect();
      let scanned = if candidate_dirs.is_empty() {
        Vec::new()
      } else {
        scan_directory_tree(manager, candidate_dirs, false, None).await
      };
      for ev in scanned {
        let ev_kind = if ev.kind == FsEventKind::Change
          && DirectoryWatcher::owner(&ev.path)
            .and_then(|owner_dir| manager.directories.get(&owner_dir))
            .is_some_and(|dw| dw.has_missing_sub(&ev.path) && !dw.has_file_sub(&ev.path))
        {
          FsEventKind::Create
        } else {
          ev.kind
        };
        let assoc = collect_present_associations(
          manager,
          &ev.path,
          &normalize_dir_path(&ev.path),
          false,
          false,
          ev_kind,
          None,
        );
        if !assoc.is_empty() {
          recovered_events.push(FsEvent {
            path: ev.path,
            kind: ev_kind,
          });
          extra_associated.extend(assoc);
        }
      }
      if !scan_new_subdir {
        let nested_candidates: Vec<InternedPath> = manager
          .directories
          .iter()
          .filter(|entry| {
            let dw = entry.value();
            dw.nested_watching && (dw.path == norm || dw.path.starts_with(&norm))
          })
          .map(|entry| entry.key().clone())
          .collect();
        if !nested_candidates.is_empty() {
          let watch_hook = disk_watcher.map(|dw| dw.as_ref() as &dyn DirWatchHook);
          let scanned = scan_directory_tree(manager, nested_candidates, false, watch_hook).await;
          collect_scanned_discoveries(
            manager,
            scanned,
            &mut recovered_events,
            &mut extra_associated,
          );
        }
      }
    }
  }

  let mut associated = collect_present_associations(
    manager,
    path,
    &norm,
    is_dir,
    is_symlink,
    effective_kind,
    (!matches!(origin, EventOrigin::Scan)).then_some(now),
  );
  let has_direct_association = !associated.is_empty();
  associated.extend(extra_associated);

  if matches!(origin, EventOrigin::Scan) {
    analyzer.invalidate_path(path);
    for (dep_path, _) in &associated {
      analyzer.invalidate_path(dep_path);
    }
  }

  let raw = has_direct_association.then(|| FsEvent {
    path: path.clone(),
    kind: effective_kind,
  });

  (!associated.is_empty() || !recovered_events.is_empty()).then(|| ResolvedEvents {
    dependencies: associated
      .into_iter()
      .map(|(dep_path, dep_kind)| FsEvent {
        path: dep_path,
        kind: dep_kind,
      })
      .collect(),
    raw,
    recovered: recovered_events,
    context_removal: None,
  })
}

fn is_relevant_disk_event(
  manager: &WatcherManager,
  path: &InternedPath,
  norm: &InternedPath,
  owner: Option<&InternedPath>,
) -> bool {
  if !manager.absent_dws.is_empty() || manager.directories.contains_key(norm) {
    return true;
  }
  if let Some(owner_dir) = owner
    && let Some(dw) = manager.directories.get(owner_dir)
    && (dw.nested_watching
      || dw.has_file_or_missing_sub(path)
      || dw.parent_watch_targets.contains(norm)
      || dw.directories.contains(norm)
      || dw.files.contains_key(path)
      || !dw.initial_scan)
  {
    return true;
  }
  for ancestor_path in path.ancestors().skip(1) {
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
        .is_some_and(|dw| dw.has_missing_sub(&ancestor))
    {
      return true;
    }
  }
  // Allow moves/removals of an unwatched ancestor directory containing a DW in O(1).
  manager.has_descendant_dw(norm)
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
    let is_watched_path = dw.has_file_or_missing_sub(path);
    let is_nested = dw.nested_watching;
    if is_dir
      && (is_watched_path || is_nested)
      && let Some(current_mtime) = mtime
    {
      mtime_accuracy(current_mtime);
    }

    // 1. Watched file/missing deduplication & baseline advance.
    let watched_mtime = if is_watched_path && !is_dir && is_symlink {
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
        && !(appeared && !dw.has_file_sub(path))
        && dw
          .files
          .get(path)
          .is_some_and(|rec| rec.time.is_some_and(|t| t.mtime == current_mtime));
      let matches_baseline = existing_reported == present
        || (is_dir && existing_reported == ReportedBaseline::Present(current_mtime))
        || scanned_file_baseline;
      if aged && matches_baseline {
        dw.record_live_update(path);
        should_proceed = false;
      } else {
        let record = dw.files.entry(path.clone()).or_default();
        record.reported = present;
        record.time = (!is_dir).then(|| FileTime::observed(current_mtime));
        dw.removed_times.remove(path);
        dw.record_live_update(path);
      }
    }

    if should_proceed {
      if !is_dir {
        let followed_dir_symlink = is_symlink
          && manager.follow_symlinks
          && dw.directories.contains(norm)
          && os_dir_path(norm).is_dir();
        if !followed_dir_symlink && dw.directories.remove(norm) {
          dw.directory_safe_times.remove(norm);
          was_dir_now_file = true;
        }
        if !followed_dir_symlink {
          if !is_watched_path && !matches!(origin, EventOrigin::Scan) {
            let initial = dw.initial_scan;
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
            if is_nested {
              dw.context_files.insert(path.clone());
            }
            dw.record_live_update(path);
          }
        }
        // Keep symlink target mtime up to date if this is an explicit directory symlink.
        if should_proceed
          && !is_watched_path
          && dw.parent_watch_targets.contains(norm)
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
          dw.record_live_update(norm);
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

#[allow(clippy::too_many_arguments)]
fn handle_remove_event(
  manager: &Arc<WatcherManager>,
  analyzer: &Arc<RecommendedAnalyzer>,
  path: &InternedPath,
  norm: &InternedPath,
  owner: Option<&InternedPath>,
  initial_missing: bool,
  is_scan: bool,
  now: u64,
) -> Option<ResolvedEvents> {
  let mut was_file = false;
  let mut was_dir = false;
  let mut is_file_or_missing = false;

  if let Some(owner_dir) = owner {
    manager.update_watcher(owner_dir, |dw| {
      was_dir = dw.directories.contains(norm);
      was_file =
        dw.context_files.contains(path) || dw.files.get(path).is_some_and(|rec| rec.time.is_some());
      is_file_or_missing = dw.has_file_or_missing_sub(path);
      dw.set_missing(path, initial_missing);
      if !is_scan {
        dw.record_live_update(path);
        dw.record_live_update(norm);
      }
      if is_file_or_missing {
        let record = dw.files.entry(path.clone()).or_default();
        record.time = None;
        record.reported = ReportedBaseline::Absent;
      }
      if !is_scan {
        dw.last_watch_event = dw.last_watch_event.max(now);
      }
    });
  }

  if was_dir || manager.directories.contains_key(norm) {
    manager.handle_directory_removed(norm);
  }

  // If an unwatched ancestor directory moved away (e.g. `parent` moved while
  // only `parent/ctx` is watched), sweep descendant DWs cleanly.
  if !was_file && manager.has_descendant_dw(norm) {
    let affected_dws: Vec<InternedPath> = manager
      .directories
      .iter()
      .filter(|entry| {
        let key = entry.key();
        key != norm && key.starts_with(norm)
      })
      .map(|entry| entry.key().clone())
      .collect();
    for dw_key in affected_dws {
      manager.handle_directory_removed(&dw_key);
    }
  }

  let mut associated = Vec::new();
  if let Some(dw) = manager.directories.get(norm)
    && dw.has_explicit_directory_sub()
  {
    for logical in dw.logical_directories() {
      associated.push((logical, FsEventKind::Remove));
    }
  }
  if is_file_or_missing && !associated.iter().any(|(existing, _)| existing == path) {
    associated.push((path.clone(), FsEventKind::Remove));
  }

  // Because `lstat(path)` failed, check ancestors on disk ONLY until we reach
  // the first existing ancestor (then switch to pure in-memory propagation).
  let mut checking_disk = true;
  for ancestor_path in path.ancestors().skip(1) {
    let ancestor = normalize_dir_path(&InternedPath::from(ancestor_path));
    if checking_disk {
      if os_dir_path(&ancestor).exists() {
        checking_disk = false;
      } else {
        analyzer.invalidate_path(&ancestor);
        manager.handle_directory_removed(&ancestor);
        collect_ancestor_association(
          manager,
          &ancestor,
          FsEventKind::Remove,
          None,
          &mut associated,
        );
        continue;
      }
    }

    collect_ancestor_association(
      manager,
      &ancestor,
      FsEventKind::Change,
      Some(now),
      &mut associated,
    );
  }

  if is_scan {
    analyzer.invalidate_path(path);
    for (dep_path, _) in &associated {
      analyzer.invalidate_path(dep_path);
    }
  }

  let context_removal = (!initial_missing
    && associated
      .iter()
      .any(|(dep, dep_kind)| *dep_kind == FsEventKind::Change && normalize_dir_path(dep) != *norm))
  .then(|| path.clone());
  let context_only_removal = context_removal.is_some() && !is_file_or_missing;
  if context_removal.is_some() {
    associated.retain_mut(|(dep, dep_kind)| {
      let dep_is_file = DirectoryWatcher::owner(dep)
        .and_then(|o| manager.directories.get(&o))
        .is_some_and(|dw| dw.has_file_or_missing_sub(dep));
      if *dep_kind == FsEventKind::Remove && !dep_is_file {
        *dep_kind = FsEventKind::Change;
        return normalize_dir_path(dep) != *norm;
      }
      true
    });
  }

  let raw = (!associated.is_empty() && !context_only_removal).then(|| FsEvent {
    path: path.clone(),
    kind: FsEventKind::Remove,
  });

  (!associated.is_empty()).then(|| ResolvedEvents {
    dependencies: associated
      .into_iter()
      .map(|(dep_path, dep_kind)| FsEvent {
        path: dep_path,
        kind: dep_kind,
      })
      .collect(),
    raw,
    recovered: Vec::new(),
    context_removal,
  })
}

/// Pure in-memory dependency lookup and `last_watch_event` bubbling for a
/// path confirmed to exist on disk (`lstat` succeeded). ZERO syscalls!
fn collect_present_associations(
  manager: &WatcherManager,
  path: &InternedPath,
  norm: &InternedPath,
  is_dir: bool,
  is_symlink: bool,
  kind: FsEventKind,
  watch_event_time: Option<u64>,
) -> Vec<(InternedPath, FsEventKind)> {
  let mut associated = Vec::new();
  let effective_dir = is_dir || (is_symlink && os_dir_path(path).is_dir());

  if effective_dir && let Some(mut dw) = manager.directories.get_mut(norm) {
    if let Some(ts) = watch_event_time {
      dw.last_watch_event = dw.last_watch_event.max(ts);
    }
    if dw.has_explicit_directory_sub() {
      for logical in dw.logical_directories() {
        associated.push((logical, kind));
      }
    }
  }

  if let Some(owner_dir) = DirectoryWatcher::owner(path)
    && let Some(dw) = manager.directories.get(&owner_dir)
  {
    let include_direct = if effective_dir && !is_symlink {
      dw.has_missing_sub(path)
    } else {
      dw.has_file_or_missing_sub(path)
    };
    if include_direct && !associated.iter().any(|(existing, _)| existing == path) {
      associated.push((path.clone(), kind));
    }
  }

  for ancestor_path in path.ancestors().skip(1) {
    let ancestor = normalize_dir_path(&InternedPath::from(ancestor_path));
    collect_ancestor_association(
      manager,
      &ancestor,
      FsEventKind::Change,
      watch_event_time,
      &mut associated,
    );
  }

  associated
}

fn collect_ancestor_association(
  manager: &WatcherManager,
  ancestor: &InternedPath,
  kind: FsEventKind,
  now: Option<u64>,
  associated: &mut Vec<(InternedPath, FsEventKind)>,
) {
  if let Some(mut dw) = manager.directories.get_mut(ancestor) {
    if let Some(now) = now
      && dw.is_active_directory()
    {
      dw.last_watch_event = dw.last_watch_event.max(now);
    }
    if dw.has_explicit_directory_sub() {
      for logical in dw.logical_directories() {
        associated.push((logical, kind));
      }
    }
  }
  if let Some(ancestor_owner) = DirectoryWatcher::owner(ancestor)
    && let Some(parent_dw) = manager.directories.get(&ancestor_owner)
    && parent_dw.has_missing_sub(ancestor)
    && !associated.iter().any(|(existing, _)| existing == ancestor)
  {
    associated.push((ancestor.clone(), kind));
  }
}

fn collect_scanned_discoveries(
  manager: &WatcherManager,
  scanned: Vec<ScannedEvent>,
  recovered: &mut EventBatch,
  extra_associated: &mut Vec<(InternedPath, FsEventKind)>,
) {
  for ev in scanned {
    let norm = normalize_dir_path(&ev.path);
    let is_dir = manager.directories.contains_key(&norm);
    let assoc =
      collect_present_associations(manager, &ev.path, &norm, is_dir, false, ev.kind, None);
    if !assoc.is_empty() {
      recovered.push(FsEvent {
        path: ev.path,
        kind: ev.kind,
      });
      extra_associated.extend(assoc);
    }
  }
}
