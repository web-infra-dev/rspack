use std::time::SystemTime;

use rspack_paths::{InternedPath, InternedPathSet};

use super::{
  DirWatchHook, ScanAncestry, ScanMode,
  fs::{ScannedEntry, ScannedEntryKind},
  on_scan_finished,
  pipeline::{ScanCompleted, ScanOutcome, ScanRequest},
};
use crate::{
  EventBatch, FsEvent, FsEventKind,
  directory_watcher::{DirectoryWatcher, NestedAttachPlan, RemovedSubdir},
  paths::normalize_dir_path,
  symlink_scope::ScopeId,
  time::FileTime,
  watcher_manager::WatcherManager,
};

pub(super) struct PendingScan {
  pub(super) dir: InternedPath,
  pub(super) ancestry: ScanAncestry,
  pub(super) initial: bool,
  pub(super) is_external_watch: bool,
}

pub(super) struct AlreadyScannedChild {
  pub(super) dir: InternedPath,
  pub(super) attach_events: EventBatch,
  pub(super) nested_subdirs: Vec<InternedPath>,
  pub(super) ancestry: ScanAncestry,
  pub(super) min_dir_start_time: u64,
  pub(super) is_external_watch: bool,
}

pub(super) struct AppliedScan {
  pub(super) events: EventBatch,
  pub(super) child_dirs: Vec<PendingScan>,
  pub(super) already_scanned_children: Vec<AlreadyScannedChild>,
  pub(super) unreadable_gone: bool,
  pub(super) restart: Option<ScanRequest>,
}

struct DiscoveredChildDir {
  entry_path: InternedPath,
  followed_real_path: Option<InternedPath>,
  mtime: Option<SystemTime>,
}

#[derive(Default)]
struct ScanApplyDiff {
  discovered_child_dirs: Vec<DiscoveredChildDir>,
  removed_real_subdirs: Vec<InternedPath>,
  replaced_real_subdirs: Vec<InternedPath>,
  released_followed_symlinks: Vec<(InternedPath, InternedPath)>,
  forgotten_waiting_symlinks: Vec<InternedPath>,
  scope: Option<ScopeId>,
}

impl ScanApplyDiff {
  fn record_removed(&mut self, entry: &InternedPath, removed: RemovedSubdir, is_replace: bool) {
    match removed {
      RemovedSubdir::None => {}
      RemovedSubdir::RealDir => {
        if is_replace {
          self.replaced_real_subdirs.push(entry.clone());
        } else {
          self.removed_real_subdirs.push(entry.clone());
        }
      }
      RemovedSubdir::FollowedSymlink(real) => {
        self.released_followed_symlinks.push((entry.clone(), real));
      }
      RemovedSubdir::WaitingSymlink => {
        self.forgotten_waiting_symlinks.push(entry.clone());
      }
    }
  }
}

fn build_scan_request(
  dw: &DirectoryWatcher,
  dir: InternedPath,
  scan_id: u64,
  mode: ScanMode,
  ancestry: ScanAncestry,
) -> ScanRequest {
  ScanRequest {
    dir,
    scan_id,
    mode,
    nested_watching: dw.nested_watching,
    watched_paths: dw.entry_subscribers().watched_target_paths(),
    ancestry,
  }
}

pub(super) fn try_begin_scan(
  manager: &WatcherManager,
  dir: InternedPath,
  mode: ScanMode,
  ancestry: ScanAncestry,
) -> Option<ScanRequest> {
  if manager.is_closed() {
    return None;
  }
  let mut dw = manager.directories.get_mut(&dir)?;
  if dw.scan().is_scanning() {
    dw.scan_mut().request_again(mode);
    return None;
  }
  let scan_id = dw.scan_mut().begin();
  Some(build_scan_request(&dw, dir, scan_id, mode, ancestry))
}

fn finish_scan_round(
  manager: &WatcherManager,
  dir: &InternedPath,
  scan_id: u64,
  ancestry: ScanAncestry,
) -> Option<ScanRequest> {
  let mut dw = manager.directories.get_mut(dir)?;
  let restart = dw.scan_mut().finish(scan_id, !manager.is_closed())?;
  Some(build_scan_request(
    &dw,
    dir.clone(),
    restart.scan_id,
    restart.mode,
    ancestry,
  ))
}

enum EarlyScanCheck {
  Stale,
  Restart(ScanRequest),
  Proceed,
}

fn check_before_apply(
  manager: &WatcherManager,
  dir: &InternedPath,
  scan_id: u64,
  mode: ScanMode,
  ancestry: &ScanAncestry,
) -> EarlyScanCheck {
  let Some(mut dw) = manager.directories.get_mut(dir) else {
    return EarlyScanCheck::Stale;
  };
  if !dw.scan().matches_id(scan_id) {
    return EarlyScanCheck::Stale;
  }
  if !dw.scan().has_scan_again() {
    return EarlyScanCheck::Proceed;
  }
  // Preserve `mode` on early restart just like Watchpack's `doScan(initial)`.
  let next_scan_id = dw.scan_mut().begin();
  EarlyScanCheck::Restart(build_scan_request(
    &dw,
    dir.clone(),
    next_scan_id,
    mode,
    ancestry.clone(),
  ))
}

fn is_child_active(
  manager: &WatcherManager,
  parent_dir: &InternedPath,
  scan_id: u64,
  child_dir: &InternedPath,
) -> bool {
  !manager.is_closed()
    && manager.directories.get(parent_dir).is_some_and(|dw| {
      dw.scan().matches_id(scan_id)
        && dw.nested_watching
        && dw.exists_on_disk
        && dw.directories.contains(child_dir)
    })
}

fn handle_unreadable_directory(
  manager: &WatcherManager,
  dir: InternedPath,
  scan_id: u64,
  mode: ScanMode,
  ancestry: ScanAncestry,
  gone: bool,
) -> Option<AppliedScan> {
  let initial = mode.is_initial();
  let parent_missing_logicals = if initial {
    manager.parent_missing_logical_paths(&dir)
  } else {
    Default::default()
  };
  let (removed, events) = {
    let mut dw = manager.directories.get_mut(&dir)?;
    if !dw.scan().matches_id(scan_id) {
      return None;
    }
    let removed = dw.clear_for_unreadable_scan();
    if gone {
      manager.unreadable_dws.remove(&dir);
      if dw.has_explicit_directory_sub() {
        manager.absent_dws.insert(dir.clone());
      }
    } else {
      manager.absent_dws.remove(&dir);
      if dw.nested_watching || dw.has_any_subscriber() {
        manager.unreadable_dws.insert(dir.clone());
      }
    }
    let events = if initial {
      dw.collect_unreadable_initial_missing(&parent_missing_logicals)
        .into_iter()
        .map(|path| FsEvent::new(path, FsEventKind::Remove))
        .collect()
    } else {
      Vec::new()
    };
    (removed, events)
  };
  manager.forget_waiting_for_dir(removed.scope, &dir);
  for (entry, real) in removed.followed_symlinks {
    manager.release_followed_dir_symlink(removed.scope, &dir, &entry, &real);
  }
  manager.clear_removed_subdirs(removed.real_subdirs);
  manager.run_cycle_gc_if_needed();

  let restart = finish_scan_round(manager, &dir, scan_id, ancestry);
  if restart.is_none() {
    on_scan_finished(&dir);
  }

  Some(AppliedScan {
    events,
    child_dirs: Vec::new(),
    already_scanned_children: Vec::new(),
    unreadable_gone: gone,
    restart,
  })
}

fn apply_scanned_entries(
  manager: &WatcherManager,
  dw: &mut DirectoryWatcher,
  accepted: Vec<ScannedEntry>,
  initial: bool,
  min_dir_start_time: Option<u64>,
  events: &mut EventBatch,
) -> ScanApplyDiff {
  let mut diff = ScanApplyDiff {
    scope: dw.scope(),
    ..Default::default()
  };
  let mut seen_paths = InternedPathSet::default();

  for entry in accepted {
    seen_paths.insert(entry.path.clone());
    match entry.kind {
      ScannedEntryKind::Directory { birthtime, mtime } => {
        let subdir_norm = normalize_dir_path(&entry.path);
        seen_paths.insert(subdir_norm.clone());
        if dw.scan().is_live_updated(&entry.path) || dw.scan().is_live_updated(&subdir_norm) {
          continue;
        }
        dw.update_link(
          &manager.links,
          &entry.path,
          entry.is_symlink,
          entry.link_target,
        );
        if entry.is_symlink {
          if !dw.is_dir_symlink_entry(&subdir_norm) && dw.directories.contains(&subdir_norm) {
            let removed = dw.remove_subdir_classified(&subdir_norm);
            diff.record_removed(&subdir_norm, removed, false);
          }
        } else if dw.is_dir_symlink_entry(&subdir_norm) {
          let removed = dw.remove_subdir_classified(&subdir_norm);
          diff.record_removed(&subdir_norm, removed, false);
        }
        let (added, event) =
          dw.apply_scan_directory(&entry.path, birthtime, mtime, initial, min_dir_start_time);
        if let Some(kind) = event {
          events.push(FsEvent::new(entry.path, kind));
        }
        if !dw.nested_watching {
          continue;
        }
        if entry.is_symlink {
          apply_scanned_dir_symlink(
            dw,
            subdir_norm,
            entry.dir_link_real_path,
            mtime,
            added,
            initial,
            &mut diff,
          );
        } else if added || initial {
          diff.discovered_child_dirs.push(DiscoveredChildDir {
            entry_path: subdir_norm,
            followed_real_path: None,
            mtime,
          });
        }
      }
      ScannedEntryKind::File { mtime } => {
        if dw.scan().is_live_updated(&entry.path) {
          continue;
        }
        dw.update_link(
          &manager.links,
          &entry.path,
          entry.is_symlink,
          entry.link_target,
        );
        let file_norm = normalize_dir_path(&entry.path);
        let removed = dw.remove_subdir_classified(&file_norm);
        diff.record_removed(&file_norm, removed, true);
        if let Some(kind) = dw.apply_scan_file(&entry.path, mtime, initial, min_dir_start_time) {
          events.push(FsEvent::new(entry.path, kind));
        }
      }
    }
  }

  let mut stale_files = Vec::new();
  for (path, rec) in &dw.files {
    if rec.time.is_some() && !seen_paths.contains(path) && !dw.scan().is_live_updated(path) {
      stale_files.push(path.clone());
    }
  }
  for stale in stale_files {
    let had_sub = dw.entry_subscribers().has_file_or_missing(&stale);
    dw.set_missing(&stale, initial);
    if had_sub {
      events.push(FsEvent::new(stale, FsEventKind::Remove));
    } else if !initial && min_dir_start_time.is_some() {
      events.push(FsEvent::new(stale, FsEventKind::Change));
    }
  }

  let mut stale_dirs = Vec::new();
  for dir_path in &dw.directories {
    if !seen_paths.contains(dir_path) && !dw.scan().is_live_updated(dir_path) {
      stale_dirs.push(dir_path.clone());
    }
  }
  for stale_dir in stale_dirs {
    let had_sub = dw.entry_subscribers().has_file_or_missing(&stale_dir);
    let was_symlink = dw.is_dir_symlink_entry(&stale_dir);
    let old_followed = dw.followed_dir_symlink(&stale_dir);
    dw.set_missing(&stale_dir, initial);
    if let Some(old_real) = old_followed {
      diff
        .released_followed_symlinks
        .push((stale_dir.clone(), old_real));
    } else if was_symlink {
      diff.forgotten_waiting_symlinks.push(stale_dir.clone());
    } else {
      diff.removed_real_subdirs.push(stale_dir.clone());
    }
    if had_sub {
      events.push(FsEvent::new(stale_dir, FsEventKind::Remove));
    } else if !initial && min_dir_start_time.is_some() {
      events.push(FsEvent::new(stale_dir, FsEventKind::Change));
    }
  }

  if initial && dw.scan().is_initial() && !dw.scan().has_initial_scan_again() {
    for missing_path in dw.finish_initial_scan_and_collect_missing(&seen_paths) {
      events.push(FsEvent::new(missing_path, FsEventKind::Remove));
    }
  }

  diff
}

fn attach_discovered_children(
  manager: &WatcherManager,
  dir: &InternedPath,
  scan_id: u64,
  child_dirs: Vec<DiscoveredChildDir>,
  next_ancestry: &ScanAncestry,
  min_dir_start_time: Option<u64>,
  events: &mut EventBatch,
) -> (Vec<PendingScan>, Vec<AlreadyScannedChild>) {
  let mut children_to_scan = Vec::new();
  let mut already_scanned = Vec::new();
  let start_time = min_dir_start_time.unwrap_or(0);
  let parent_is_external = manager
    .directories
    .get(dir)
    .is_some_and(|dw| dw.has_external_symlink_context());

  for child in child_dirs {
    let child_entry = child.entry_path;
    if !is_child_active(manager, dir, scan_id, &child_entry) {
      continue;
    }

    if let Some(real_path) = child.followed_real_path {
      if let Some(attach) = manager.attach_followed_dir_symlink(
        dir,
        &child_entry,
        &real_path,
        child.mtime,
        min_dir_start_time,
        Some(scan_id),
      ) {
        if attach.needs_scan {
          events.extend(attach.attach_events);
          children_to_scan.push(PendingScan {
            dir: attach.target_dir,
            ancestry: next_ancestry.clone(),
            initial: attach.initial,
            is_external_watch: true,
          });
        } else {
          already_scanned.push(AlreadyScannedChild {
            dir: attach.target_dir,
            attach_events: attach.attach_events,
            nested_subdirs: attach.nested_subdirs,
            ancestry: next_ancestry.clone(),
            min_dir_start_time: start_time,
            is_external_watch: true,
          });
        }
      }
      continue;
    }

    manager.propagate_scope_and_chain_to_real_child(dir, &child_entry);
    let (prev_exists, was_initial, rescan_self, attach_events, nested_subdirs) = {
      let mut child_dw = manager.watcher_mut(&child_entry);
      let prev_exists = child_dw.exists_on_disk;
      let was_initial = child_dw.scan().is_initial();
      let turned_nested = child_dw.attach_parent_context(dir.clone());
      if !was_initial && prev_exists {
        let attach_events = if let Some(min_st) = min_dir_start_time {
          child_dw.collect_directory_attach_events(min_st, false, child.mtime)
        } else {
          Vec::new()
        };
        let (rescan_self, nested_subdirs) =
          match child_dw.nested_attach_plan(turned_nested, manager.follow_symlinks) {
            NestedAttachPlan::None => (false, Vec::new()),
            NestedAttachPlan::RescanSelf => (true, Vec::new()),
            NestedAttachPlan::AttachSubdirs(subdirs) => (false, subdirs),
          };
        (
          prev_exists,
          was_initial,
          rescan_self,
          attach_events,
          nested_subdirs,
        )
      } else {
        (prev_exists, was_initial, false, Vec::new(), Vec::new())
      }
    };
    if !is_child_active(manager, dir, scan_id, &child_entry) {
      let kept_explicit = {
        if let Some(mut child_dw) = manager.directories.get_mut(&child_entry)
          && child_dw.has_explicit_directory_sub()
        {
          child_dw.clear_parent_context();
          if !prev_exists {
            child_dw.mark_exists_on_disk(false);
            manager.absent_dws.insert(child_entry.clone());
          }
          true
        } else {
          false
        }
      };
      if !kept_explicit {
        manager.unsubscribe_parents(vec![child_entry]);
      }
      continue;
    }
    manager.absent_dws.remove(&child_entry);
    if !was_initial && prev_exists {
      if rescan_self {
        events.extend(attach_events);
        children_to_scan.push(PendingScan {
          dir: child_entry,
          ancestry: next_ancestry.clone(),
          initial: true,
          is_external_watch: parent_is_external,
        });
      } else {
        already_scanned.push(AlreadyScannedChild {
          dir: child_entry,
          attach_events,
          nested_subdirs,
          ancestry: next_ancestry.clone(),
          min_dir_start_time: start_time,
          is_external_watch: parent_is_external,
        });
      }
    } else {
      children_to_scan.push(PendingScan {
        dir: child_entry,
        ancestry: next_ancestry.clone(),
        initial: was_initial,
        is_external_watch: parent_is_external,
      });
    }
  }

  (children_to_scan, already_scanned)
}

#[inline(never)]
pub(super) fn apply_scan_completed(
  manager: &WatcherManager,
  completed: ScanCompleted,
  watch_hook: Option<&dyn DirWatchHook>,
) -> Option<AppliedScan> {
  if manager.is_closed() {
    return None;
  }

  let ScanCompleted {
    dir,
    scan_id,
    mode,
    ancestry,
    outcome,
  } = completed;

  match check_before_apply(manager, &dir, scan_id, mode, &ancestry) {
    EarlyScanCheck::Stale => return None,
    EarlyScanCheck::Restart(req) => {
      return Some(AppliedScan {
        events: Vec::new(),
        child_dirs: Vec::new(),
        already_scanned_children: Vec::new(),
        unreadable_gone: false,
        restart: Some(req),
      });
    }
    EarlyScanCheck::Proceed => {}
  }

  match outcome {
    ScanOutcome::Aborted => {
      if let Some(mut dw) = manager.directories.get_mut(&dir) {
        dw.scan_mut().finish(scan_id, false);
      }
      None
    }
    ScanOutcome::Unreadable { gone } => {
      handle_unreadable_directory(manager, dir, scan_id, mode, ancestry, gone)
    }
    ScanOutcome::Entries {
      real_dir,
      dir_mtime,
      entries,
    } => {
      let initial = mode.is_initial();
      let min_dir_start_time = manager.min_ancestor_dir_start_time(&dir);
      let mut events = Vec::new();
      let diff = {
        let mut dw = manager.directories.get_mut(&dir)?;
        if !dw.scan().matches_id(scan_id) {
          return None;
        }
        dw.mark_exists_on_disk(true);
        manager.absent_dws.remove(&dir);
        manager.unreadable_dws.remove(&dir);
        manager.clear_swept_absent_ancestors(&dir);
        if initial && let Some(mtime) = dir_mtime {
          let dir_time = FileTime::initial(mtime);
          let effective_start = match (dw.min_directory_start_time(), min_dir_start_time) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
          };
          if effective_start.is_some_and(|st| st > 0 && dir_time.safe_time >= st) {
            dw.record_observed_dir_time(dir_time);
            events.push(FsEvent::new(dir.clone(), FsEventKind::Change));
          }
        }
        apply_scanned_entries(
          manager,
          &mut dw,
          entries,
          initial,
          min_dir_start_time,
          &mut events,
        )
      };

      for stale_dir in diff.removed_real_subdirs {
        manager.handle_directory_removed(&stale_dir);
      }
      for replaced_dir in diff.replaced_real_subdirs {
        manager.handle_directory_not_dir(&replaced_dir);
      }
      let handover_scans = if !diff.forgotten_waiting_symlinks.is_empty()
        || !diff.released_followed_symlinks.is_empty()
      {
        finalize_scan_symlink_changes(
          manager,
          &dir,
          diff.scope,
          diff.forgotten_waiting_symlinks,
          diff.released_followed_symlinks,
          &mut events,
        )
      } else {
        Vec::new()
      };

      if manager.follow_symlinks
        && let Some(hook) = watch_hook
        && let Some(dirs) = manager
          .directories
          .get(&dir)
          .and_then(|dw| dw.links.as_ref().map(|links| links.watch_dirs()))
      {
        hook.watch_external(&dirs);
      }

      let (mut child_dirs, already_scanned_children) = if diff.discovered_child_dirs.is_empty() {
        (Vec::new(), Vec::new())
      } else {
        let pushed;
        let next_ancestry = match real_dir {
          Some(real) => {
            pushed = ancestry.pushed(real);
            &pushed
          }
          None => &ancestry,
        };
        attach_discovered_children(
          manager,
          &dir,
          scan_id,
          diff.discovered_child_dirs,
          next_ancestry,
          min_dir_start_time,
          &mut events,
        )
      };
      child_dirs.extend(handover_scans);

      let restart = finish_scan_round(manager, &dir, scan_id, ancestry);
      if restart.is_none() {
        on_scan_finished(&dir);
      }

      Some(AppliedScan {
        events,
        child_dirs,
        already_scanned_children,
        unreadable_gone: false,
        restart,
      })
    }
  }
}

#[inline(never)]
fn apply_scanned_dir_symlink(
  dw: &mut DirectoryWatcher,
  subdir_norm: InternedPath,
  dir_link_real_path: Option<InternedPath>,
  mtime: Option<SystemTime>,
  added: bool,
  initial: bool,
  diff: &mut ScanApplyDiff,
) {
  dw.record_dir_symlink_entry(subdir_norm.clone());
  if let Some(real_path) = dir_link_real_path.map(|p| normalize_dir_path(&p)) {
    if let Some(old_real) = dw.followed_dir_symlink(&subdir_norm)
      && old_real != real_path
    {
      dw.remove_followed_dir_symlink(&subdir_norm);
      diff
        .released_followed_symlinks
        .push((subdir_norm.clone(), old_real));
    }
    if added || initial || !dw.has_followed_dir_symlink(&subdir_norm) {
      diff.discovered_child_dirs.push(DiscoveredChildDir {
        entry_path: subdir_norm,
        followed_real_path: Some(real_path),
        mtime,
      });
    }
  } else if let Some(old_real) = dw.remove_followed_dir_symlink(&subdir_norm) {
    diff
      .released_followed_symlinks
      .push((subdir_norm, old_real));
  } else {
    diff.forgotten_waiting_symlinks.push(subdir_norm);
  }
}

#[inline(never)]
fn finalize_scan_symlink_changes(
  manager: &WatcherManager,
  dir: &InternedPath,
  scope: Option<ScopeId>,
  forgotten_waiting_symlinks: Vec<InternedPath>,
  released_followed_symlinks: Vec<(InternedPath, InternedPath)>,
  events: &mut EventBatch,
) -> Vec<PendingScan> {
  let had_symlink_releases = !released_followed_symlinks.is_empty();
  for waiting_entry in forgotten_waiting_symlinks {
    manager.forget_waiting_entry(scope, dir, &waiting_entry);
  }
  let mut handover_scans = Vec::new();
  for (entry, real) in released_followed_symlinks {
    if let Some(attach) = manager.release_followed_dir_symlink(scope, dir, &entry, &real) {
      events.extend(attach.attach_events);
      if attach.needs_scan {
        handover_scans.push(PendingScan {
          dir: attach.target_dir,
          ancestry: ScanAncestry::empty(),
          initial: attach.initial,
          is_external_watch: true,
        });
      }
    }
  }
  if had_symlink_releases {
    manager.run_cycle_gc_if_needed();
  }
  handover_scans
}
