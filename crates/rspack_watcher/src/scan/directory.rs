use std::{
  sync::Arc,
  time::{Duration, SystemTime},
};

use rspack_paths::{InternedPath, InternedPathSet};

use super::{
  PendingScan, ScanAncestry, ScannedEvent,
  fs::{
    ContextSymlinkTarget, DirPathsResult, EBUSY_MAX_RETRIES, ScannedEntry, ScannedEntryKind,
    is_retryable_ebusy, read_single_directory_paths, stat_accepted_entries,
  },
  task::{ScanControl, ScanRoundConfig, ScanTask},
};
use crate::{
  FsEventKind, SymlinkWatchTarget,
  directory_watcher::DirectoryWatcher,
  time::FileTime,
  watcher_manager::{WatcherManager, normalize_dir_path},
};

pub(crate) struct AlreadyScannedChild {
  pub(super) dir: InternedPath,
  pub(super) attach_events: Vec<ScannedEvent>,
  pub(super) nested_subdirs: Vec<InternedPath>,
  pub(super) ancestry: ScanAncestry,
  pub(super) min_dir_start_time: u64,
}

pub(super) enum DirectoryScanOutcome {
  Done {
    events: Vec<ScannedEvent>,
    child_dirs: Vec<PendingScan>,
    already_scanned_children: Vec<AlreadyScannedChild>,
    symlink_watch_targets: Vec<SymlinkWatchTarget>,
    dir_read: bool,
  },
  Restart,
  Stop,
}

struct DiscoveredChildDir {
  dir: InternedPath,
  mtime: Option<SystemTime>,
}

struct DiscoveredFileSymlink {
  link_path: InternedPath,
  target_file: InternedPath,
  target_mtime: Option<SystemTime>,
}

struct DiscoveredDirSymlink {
  link_path: InternedPath,
  target_dir: InternedPath,
  target_mtime: Option<SystemTime>,
}

struct DiscoveredDanglingSymlink {
  link_path: InternedPath,
  target: InternedPath,
}

#[derive(Default)]
struct ScanApplyDiff {
  discovered_child_dirs: Vec<DiscoveredChildDir>,
  discovered_file_symlinks: Vec<DiscoveredFileSymlink>,
  discovered_dir_symlinks: Vec<DiscoveredDirSymlink>,
  discovered_dangling_symlinks: Vec<DiscoveredDanglingSymlink>,
  cleared_symlinks: Vec<InternedPath>,
  removed_subdirs: Vec<InternedPath>,
  replaced_subdirs: Vec<InternedPath>,
}

async fn read_dir_paths_with_retry(
  manager: &Arc<WatcherManager>,
  norm: &InternedPath,
  follow_symlinks: bool,
  read_dir_mtime: bool,
  ancestry: &ScanAncestry,
) -> Option<DirPathsResult> {
  let dir_clone = norm.clone();
  let mut attempt = 0u32;

  loop {
    if manager.is_closed() {
      return None;
    }

    let dir_arg = dir_clone.clone();
    let ancestry_arg = ancestry.clone();
    let blocking_res = tokio::task::spawn_blocking(move || {
      read_single_directory_paths(
        &dir_arg,
        follow_symlinks,
        read_dir_mtime,
        ancestry_arg.as_slice(),
      )
    })
    .await;

    match blocking_res {
      Ok(Ok(result)) => return Some(result),
      Ok(Err(err)) if is_retryable_ebusy(&err) && attempt < EBUSY_MAX_RETRIES => {
        attempt += 1;
        tokio::time::sleep(Duration::from_millis(50 * u64::from(attempt))).await;
      }
      Ok(Err(_)) | Err(_) => return Some(DirPathsResult::Unreadable),
    }
  }
}

fn handle_unreadable_directory(task: &ScanTask<'_>, initial: bool) -> DirectoryScanOutcome {
  let manager = task.manager();
  let dir = task.dir();
  let parent_missing_logicals = manager.parent_missing_logical_paths(dir);
  let Some((removed_subdirs, events)) = task.commit(|dw| {
    let removed_subdirs = dw.clear_for_unreadable_scan();
    if dw.has_explicit_directory_sub() {
      manager.absent_dws.insert(dir.clone());
    }
    let events = if initial {
      dw.collect_unreadable_initial_missing(&parent_missing_logicals)
        .into_iter()
        .map(|path| ScannedEvent {
          path,
          kind: FsEventKind::Remove,
        })
        .collect()
    } else {
      Vec::new()
    };
    (removed_subdirs, events)
  }) else {
    return DirectoryScanOutcome::Stop;
  };
  let symlink_watch_targets = manager.clear_removed_subdirs(removed_subdirs);

  DirectoryScanOutcome::Done {
    events,
    child_dirs: Vec::new(),
    already_scanned_children: Vec::new(),
    symlink_watch_targets,
    dir_read: false,
  }
}

#[derive(Default)]
struct ScanRoundAccumulator {
  events: Vec<ScannedEvent>,
  child_dirs: Vec<PendingScan>,
  already_scanned: Vec<AlreadyScannedChild>,
  symlink_watch_targets: Vec<SymlinkWatchTarget>,
}

struct AttachedChild {
  dir: InternedPath,
  prev_exists: bool,
  was_initial: bool,
  rescan_self: bool,
  attach_events: Vec<ScannedEvent>,
  nested_subdirs: Vec<InternedPath>,
}

impl ScanRoundAccumulator {
  fn queue_attached_child(
    &mut self,
    attached: AttachedChild,
    next_ancestry: &ScanAncestry,
    start_time: u64,
  ) {
    if !attached.was_initial && attached.prev_exists {
      if attached.rescan_self {
        self.events.extend(attached.attach_events);
        self.child_dirs.push(PendingScan {
          dir: attached.dir,
          ancestry: next_ancestry.clone(),
          initial: true,
        });
      } else {
        self.already_scanned.push(AlreadyScannedChild {
          dir: attached.dir,
          attach_events: attached.attach_events,
          nested_subdirs: attached.nested_subdirs,
          ancestry: next_ancestry.clone(),
          min_dir_start_time: start_time,
        });
      }
    } else {
      self.child_dirs.push(PendingScan {
        dir: attached.dir,
        ancestry: next_ancestry.clone(),
        initial: attached.was_initial,
      });
    }
  }

  fn into_done(self, dir_read: bool) -> DirectoryScanOutcome {
    DirectoryScanOutcome::Done {
      events: self.events,
      child_dirs: self.child_dirs,
      already_scanned_children: self.already_scanned,
      symlink_watch_targets: self.symlink_watch_targets,
      dir_read,
    }
  }
}

struct ScanApplyContext<'a> {
  initial: bool,
  min_dir_start_time: Option<u64>,
  seen_paths: InternedPathSet,
  diff: ScanApplyDiff,
  events: &'a mut Vec<ScannedEvent>,
}

impl<'a> ScanApplyContext<'a> {
  fn new(
    initial: bool,
    min_dir_start_time: Option<u64>,
    events: &'a mut Vec<ScannedEvent>,
  ) -> Self {
    Self {
      initial,
      min_dir_start_time,
      seen_paths: InternedPathSet::default(),
      diff: ScanApplyDiff::default(),
      events,
    }
  }

  fn emit_stale_entry_event(&mut self, path: InternedPath, had_sub: bool) {
    if had_sub {
      self.events.push(ScannedEvent {
        path,
        kind: FsEventKind::Remove,
      });
    } else if !self.initial && self.min_dir_start_time.is_some() {
      self.events.push(ScannedEvent {
        path,
        kind: FsEventKind::Change,
      });
    }
  }

  fn apply_directory(
    &mut self,
    dw: &mut DirectoryWatcher,
    path: InternedPath,
    birthtime: SystemTime,
    mtime: Option<SystemTime>,
  ) {
    let subdir_norm = normalize_dir_path(&path);
    self.seen_paths.insert(subdir_norm.clone());
    if dw.scan().is_live_updated(&path) || dw.scan().is_live_updated(&subdir_norm) {
      return;
    }
    if dw.routes().has_outgoing_symlink(&path) {
      self.diff.cleared_symlinks.push(path.clone());
    }
    let (added, event) = dw.apply_scan_directory(
      &path,
      birthtime,
      mtime,
      self.initial,
      self.min_dir_start_time,
    );
    if let Some(kind) = event {
      self.events.push(ScannedEvent { path, kind });
    }
    if dw.nested_watching && (added || self.initial) {
      self.diff.discovered_child_dirs.push(DiscoveredChildDir {
        dir: subdir_norm,
        mtime,
      });
    }
  }

  fn apply_file(
    &mut self,
    dw: &mut DirectoryWatcher,
    path: InternedPath,
    mtime: SystemTime,
    symlink_target: Option<ContextSymlinkTarget>,
  ) {
    if dw.scan().is_live_updated(&path) {
      return;
    }
    let file_norm = normalize_dir_path(&path);
    if dw.remove_subdir(&file_norm) {
      self.diff.replaced_subdirs.push(file_norm);
    }
    match if dw.nested_watching {
      symlink_target
    } else {
      None
    } {
      Some(ContextSymlinkTarget::File {
        target: target_file,
        mtime: target_mtime,
      }) => {
        self
          .diff
          .discovered_file_symlinks
          .push(DiscoveredFileSymlink {
            link_path: path.clone(),
            target_file,
            target_mtime,
          });
      }
      Some(ContextSymlinkTarget::Directory {
        target: target_dir,
        mtime: target_mtime,
      }) => {
        self
          .diff
          .discovered_dir_symlinks
          .push(DiscoveredDirSymlink {
            link_path: path.clone(),
            target_dir,
            target_mtime,
          });
      }
      Some(ContextSymlinkTarget::Dangling { target }) => {
        self
          .diff
          .discovered_dangling_symlinks
          .push(DiscoveredDanglingSymlink {
            link_path: path.clone(),
            target,
          });
      }
      None => {
        if dw.routes().has_outgoing_symlink(&path) {
          self.diff.cleared_symlinks.push(path.clone());
        }
      }
    }
    if let Some(kind) = dw.apply_scan_file(&path, mtime, self.initial, self.min_dir_start_time) {
      self.events.push(ScannedEvent { path, kind });
    }
  }

  fn sweep_stale_entries(&mut self, dw: &mut DirectoryWatcher) {
    let stale_files: Vec<_> = dw
      .files
      .iter()
      .filter(|(path, rec)| {
        rec.time.is_some() && !self.seen_paths.contains(*path) && !dw.scan().is_live_updated(path)
      })
      .map(|(path, _)| path.clone())
      .collect();
    for stale in stale_files {
      let had_sub = dw.routes().entry_subscribers().has_file_or_missing(&stale);
      if dw.routes().has_outgoing_symlink(&stale) {
        self.diff.cleared_symlinks.push(stale.clone());
      }
      dw.set_missing(&stale, self.initial);
      self.emit_stale_entry_event(stale, had_sub);
    }

    let stale_dirs: Vec<_> = dw
      .subdirs()
      .filter(|dir_path| {
        !self.seen_paths.contains(*dir_path) && !dw.scan().is_live_updated(dir_path)
      })
      .cloned()
      .collect();
    for stale_dir in stale_dirs {
      let had_sub = dw
        .routes()
        .entry_subscribers()
        .has_file_or_missing(&stale_dir);
      dw.set_missing(&stale_dir, self.initial);
      self.diff.removed_subdirs.push(stale_dir.clone());
      self.emit_stale_entry_event(stale_dir, had_sub);
    }
  }
}

fn apply_scanned_entries(
  dw: &mut DirectoryWatcher,
  accepted: Vec<ScannedEntry>,
  initial: bool,
  min_dir_start_time: Option<u64>,
  events: &mut Vec<ScannedEvent>,
) -> ScanApplyDiff {
  let mut ctx = ScanApplyContext::new(initial, min_dir_start_time, events);

  for entry in accepted {
    ctx.seen_paths.insert(entry.path.clone());
    match entry.kind {
      ScannedEntryKind::Directory { birthtime, mtime } => {
        ctx.apply_directory(dw, entry.path, birthtime, mtime);
      }
      ScannedEntryKind::File {
        mtime,
        symlink_target,
      } => {
        ctx.apply_file(dw, entry.path, mtime, symlink_target);
      }
    }
  }

  ctx.sweep_stale_entries(dw);

  if initial && dw.scan().is_initial() && !dw.scan().has_initial_scan_again() {
    for missing_path in dw.finish_initial_scan_and_collect_missing(&ctx.seen_paths) {
      ctx.events.push(ScannedEvent {
        path: missing_path,
        kind: FsEventKind::Remove,
      });
    }
  }

  ctx.diff
}

#[inline(never)]
fn attach_discovered_children(
  task: &ScanTask<'_>,
  child_dirs: Vec<DiscoveredChildDir>,
  next_ancestry: &ScanAncestry,
  min_dir_start_time: Option<u64>,
  acc: &mut ScanRoundAccumulator,
) {
  let manager = task.manager();
  let dir = task.dir();
  let start_time = min_dir_start_time.unwrap_or(0);

  for DiscoveredChildDir {
    dir: child_dir,
    mtime: child_mtime,
  } in child_dirs
  {
    if !task.is_child_active(&child_dir) {
      continue;
    }
    let attached = {
      let mut child = manager.watcher_mut(&child_dir);
      let prev_exists = child.exists_on_disk;
      let was_initial = child.scan().is_initial();
      let turned_nested = child.attach_parent_context(dir.clone());
      if !was_initial && prev_exists {
        let attach_events = min_dir_start_time.map_or_default(|min_st| {
          child
            .collect_directory_attach_events(min_st, false, child_mtime)
            .into_iter()
            .map(|(path, kind)| ScannedEvent { path, kind })
            .collect()
        });
        let plan = child.nested_attach_plan(turned_nested, manager.follow_symlinks);
        AttachedChild {
          dir: child_dir.clone(),
          prev_exists,
          was_initial,
          rescan_self: plan.rescan_self,
          attach_events,
          nested_subdirs: plan.attach_subdirs,
        }
      } else {
        AttachedChild {
          dir: child_dir.clone(),
          prev_exists,
          was_initial,
          rescan_self: false,
          attach_events: Vec::new(),
          nested_subdirs: Vec::new(),
        }
      }
    };
    if !task.is_child_active(&child_dir) {
      rollback_inactive_child(manager, dir, child_dir, attached.prev_exists);
      continue;
    }
    manager.absent_dws.remove(&child_dir);
    acc.queue_attached_child(attached, next_ancestry, start_time);
  }
}

fn rollback_inactive_child(
  manager: &WatcherManager,
  parent_dir: &InternedPath,
  child_dir: InternedPath,
  prev_exists: bool,
) {
  let kept_explicit = if let Some(mut child) = manager.directories.get_mut(&child_dir)
    && child.has_explicit_directory_sub()
  {
    child.detach_parent_context(parent_dir);
    if !prev_exists {
      child.mark_exists_on_disk(false);
      manager.absent_dws.insert(child_dir.clone());
    }
    true
  } else {
    false
  };
  if !kept_explicit {
    manager.cascade_detach_dir_forwards(vec![(parent_dir.clone(), child_dir)]);
  }
}

#[inline(never)]
async fn attach_discovered_dir_symlinks(
  task: &ScanTask<'_>,
  dir_symlinks: Vec<DiscoveredDirSymlink>,
  next_ancestry: &ScanAncestry,
  min_dir_start_time: Option<u64>,
  acc: &mut ScanRoundAccumulator,
) {
  let manager = task.manager();
  let dir = task.dir();
  let start_time = min_dir_start_time.unwrap_or(0);

  for DiscoveredDirSymlink {
    link_path,
    target_dir,
    target_mtime,
  } in dir_symlinks
  {
    if !task.is_active() {
      break;
    }
    let target_norm = normalize_dir_path(&target_dir);
    if next_ancestry
      .as_slice()
      .iter()
      .any(|ancestor| ancestor.as_path().starts_with(target_norm.as_path()))
    {
      manager.detach_symlink_forward(dir, &link_path);
      continue;
    }
    let Some((attach, watch_target)) = manager
      .attach_context_dir_symlink(
        dir,
        link_path.clone(),
        &target_norm,
        target_mtime,
        min_dir_start_time,
      )
      .await
    else {
      continue;
    };
    if !task.is_active() {
      manager.detach_symlink_forward(dir, &link_path);
      break;
    }
    acc.symlink_watch_targets.push(watch_target);
    let attach_events = attach
      .attach_events
      .into_iter()
      .map(|(path, kind)| ScannedEvent { path, kind })
      .collect();
    acc.queue_attached_child(
      AttachedChild {
        dir: attach.target_norm,
        prev_exists: attach.prev_exists,
        was_initial: attach.was_initial,
        rescan_self: attach.rescan_self,
        attach_events,
        nested_subdirs: attach.nested_subdirs,
      },
      next_ancestry,
      start_time,
    );
  }
}

enum IgnoredFilterResult {
  Accepted(Vec<InternedPath>),
  Interrupted(DirectoryScanOutcome),
}

async fn filter_ignored_paths(
  task: &ScanTask<'_>,
  raw_paths: Vec<InternedPath>,
  watched_paths: &InternedPathSet,
) -> IgnoredFilterResult {
  let manager = task.manager();
  if manager.has_no_ignored() {
    return IgnoredFilterResult::Accepted(raw_paths);
  }
  let check_control = manager.has_async_ignored();
  let mut accepted = Vec::with_capacity(raw_paths.len());
  for path in raw_paths {
    if !watched_paths.contains(&path) {
      if check_control {
        match task.control() {
          ScanControl::Continue => {}
          ScanControl::Restart => {
            return IgnoredFilterResult::Interrupted(DirectoryScanOutcome::Restart);
          }
          ScanControl::Stop => {
            return IgnoredFilterResult::Interrupted(DirectoryScanOutcome::Stop);
          }
        }
      }
      if manager.is_ignored_path(path.as_ref()).await {
        continue;
      }
    }
    accepted.push(path);
  }
  IgnoredFilterResult::Accepted(accepted)
}

#[inline(never)]
pub(super) async fn scan_watched_directory(
  task: &ScanTask<'_>,
  config: ScanRoundConfig,
  ancestry: &ScanAncestry,
) -> DirectoryScanOutcome {
  let manager = task.manager();
  let dir = task.dir();
  let follow_symlinks = manager.follow_symlinks && config.nested_watching;
  let read_dir_mtime = config.initial && config.nested_watching;
  let Some(paths_result) =
    read_dir_paths_with_retry(manager, dir, follow_symlinks, read_dir_mtime, ancestry).await
  else {
    return DirectoryScanOutcome::Stop;
  };

  let (real_dir, dir_mtime, raw_paths) = match paths_result {
    DirPathsResult::Unreadable => return handle_unreadable_directory(task, config.initial),
    DirPathsResult::Paths {
      real_dir,
      dir_mtime,
      paths,
    } => (real_dir, dir_mtime, paths),
  };

  let accepted_paths = match filter_ignored_paths(task, raw_paths, &config.watched_paths).await {
    IgnoredFilterResult::Accepted(paths) => paths,
    IgnoredFilterResult::Interrupted(outcome) => return outcome,
  };

  match task.control() {
    ScanControl::Continue => {}
    ScanControl::Restart => return DirectoryScanOutcome::Restart,
    ScanControl::Stop => return DirectoryScanOutcome::Stop,
  }

  let accepted = if accepted_paths.is_empty() {
    Vec::new()
  } else {
    let real_dir_arg = real_dir.clone();
    let watched_paths = config.watched_paths;
    let follow_symlinks = manager.follow_symlinks;
    tokio::task::spawn_blocking(move || {
      stat_accepted_entries(
        real_dir_arg.as_ref(),
        accepted_paths,
        &watched_paths,
        follow_symlinks,
      )
    })
    .await
    .unwrap_or_default()
  };

  let min_dir_start_time = manager.min_ancestor_dir_start_time(dir);
  let mut acc = ScanRoundAccumulator::default();
  let Some(diff) = task.commit(|dw| {
    dw.mark_exists_on_disk(true);
    manager.absent_dws.remove(dir);
    if config.initial
      && let Some(mtime) = dir_mtime
    {
      let dir_time = FileTime::initial(mtime);
      let effective_start = match (dw.min_directory_start_time(), min_dir_start_time) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
      };
      if effective_start.is_some_and(|st| st > 0 && dir_time.safe_time >= st) {
        dw.record_observed_dir_time(dir_time);
        acc.events.push(ScannedEvent {
          path: dir.clone(),
          kind: FsEventKind::Change,
        });
      }
    }
    apply_scanned_entries(
      dw,
      accepted,
      config.initial,
      min_dir_start_time,
      &mut acc.events,
    )
  }) else {
    return DirectoryScanOutcome::Stop;
  };

  for stale_dir in diff.removed_subdirs {
    acc
      .symlink_watch_targets
      .extend(manager.handle_directory_removed(&stale_dir));
  }
  for replaced_dir in diff.replaced_subdirs {
    acc
      .symlink_watch_targets
      .extend(manager.handle_directory_not_dir(&replaced_dir));
  }
  for stale_link in diff.cleared_symlinks {
    manager.detach_symlink_forward(dir, &stale_link);
  }

  for DiscoveredFileSymlink {
    link_path,
    target_file,
    target_mtime,
  } in diff.discovered_file_symlinks
  {
    if let Some(target) = manager
      .attach_context_file_symlink(dir, link_path, target_file, target_mtime)
      .await
    {
      acc.symlink_watch_targets.push(target);
    }
  }
  for DiscoveredDanglingSymlink { link_path, target } in diff.discovered_dangling_symlinks {
    if let Some(watch_target) = manager
      .attach_context_dangling_symlink(dir, link_path, target)
      .await
    {
      acc.symlink_watch_targets.push(watch_target);
    }
  }

  if !diff.discovered_child_dirs.is_empty() || !diff.discovered_dir_symlinks.is_empty() {
    let next_ancestry = match real_dir {
      Some(real) => ancestry.pushed(real),
      None => ancestry.clone(),
    };
    if !diff.discovered_child_dirs.is_empty() {
      attach_discovered_children(
        task,
        diff.discovered_child_dirs,
        &next_ancestry,
        min_dir_start_time,
        &mut acc,
      );
    }
    if !diff.discovered_dir_symlinks.is_empty() {
      attach_discovered_dir_symlinks(
        task,
        diff.discovered_dir_symlinks,
        &next_ancestry,
        min_dir_start_time,
        &mut acc,
      )
      .await;
    }
  }

  acc.into_done(true)
}
