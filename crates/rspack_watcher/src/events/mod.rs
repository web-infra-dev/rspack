mod associations;
mod present;
mod recover;
mod remove;

use std::sync::{Arc, Mutex};

use associations::{PresentPathKind, UniqueEvents, collect_present_associations};
use present::{PresentEntry, PresentUpdate, update_present_entry};
use recover::{
  RecoveryAccumulator, recover_absent_explicit_dirs, recover_reappeared_subtrees, scan_new_subdir,
};
use remove::{RemoveOptions, handle_remove_event};
use rspack_paths::InternedPath;
use rspack_util::time::current_time;

use crate::{
  FsEventKind, ResolvedEvents,
  analyzer::{Analyzer, RecommendedAnalyzer},
  context_links::FileLink,
  directory_watcher::DirectoryWatcher,
  disk_watcher::DiskWatcher,
  paths::LogicalPath,
  scan::{ContextLink, resolve_context_link},
  time::{FileRecord, ReportedBaseline},
  watcher_manager::{WatcherManager, normalize_dir_path, os_dir_path},
};

#[derive(Clone, Copy)]
pub(crate) enum EventOrigin {
  Disk {
    appeared: bool,
    from_directory_link: bool,
  },
  Linked(std::time::SystemTime),
  Injected,
  Scan,
}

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

enum ClassifiedEvent {
  Remove,
  Present {
    kind: FsEventKind,
    replaced_on_disk: bool,
    entry: PresentEntry,
  },
}

// A recursive link watch can report children of directories the scan skipped.
// An active parent already passed the scan filter. Only check the missing
// part of the path, without holding a directory lock across the predicate.
async fn ignored_link_ancestor(manager: &WatcherManager, path: &InternedPath) -> bool {
  let mut unscanned = Vec::new();
  for parent in path.ancestors().skip(1) {
    if manager
      .get(&InternedPath::from(parent))
      .is_some_and(|dw| dw.nested_watching)
    {
      break;
    }
    unscanned.push(parent);
  }
  for parent in unscanned.into_iter().rev() {
    if manager.is_ignored_path(parent).await {
      return true;
    }
  }
  false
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
  retargeted_links: &[LogicalPath],
) -> Option<ResolvedEvents> {
  if let EventOrigin::Disk {
    from_directory_link: true,
    ..
  } = origin
    && !manager.has_no_ignored()
    && ignored_link_ancestor(manager, path).await
  {
    return None;
  }
  if !matches!(origin, EventOrigin::Scan) && manager.is_ignored_path(path.as_ref()).await {
    // An exact directory ignore can still allow explicit files inside it.
    let EventOrigin::Disk { appeared, .. } = origin else {
      return None;
    };
    if !manager.follow_symlinks
      || (!appeared && kind != FsEventKind::Remove)
      || !manager
        .get(path)
        .is_some_and(|dw| dw.entry_subscribers().aliased_files().next().is_some())
    {
      return None;
    }
    let target = EventTarget::new(path);
    if kind == FsEventKind::Remove {
      invalidate_removed_directory(&target, disk_watcher);
    }
    if !os_dir_path(path).is_dir() {
      return remove::remove_ignored_file_parent(manager, &target);
    }
    let mut recovery = RecoveryAccumulator::default();
    recover_reappeared_subtrees(
      manager,
      &target.norm,
      false,
      kind == FsEventKind::Remove,
      disk_watcher,
      &mut recovery,
    )
    .await;
    return (!recovery.dependencies.is_empty()).then(|| ResolvedEvents {
      dependencies: recovery.dependencies,
      raw: Vec::new(),
      recovered: recovery.recovered.into_vec(),
      context_removal: None,
    });
  }

  let primary = process_accepted_event(
    manager,
    analyzer,
    path,
    kind,
    origin,
    disk_watcher,
    retargeted_links,
  )
  .await;
  if !manager.follow_symlinks {
    return primary;
  }

  match origin {
    EventOrigin::Disk { .. } => {
      let aliases = manager.links.aliases(path);
      if aliases.is_empty() {
        return primary;
      }
      let Some(mtime) = crate::time::disk_mtime(path) else {
        return primary;
      };
      let mut linked = Vec::new();
      for alias in aliases {
        if !manager.is_ignored_path(alias.as_path()).await
          && let Some(events) = process_accepted_event(
            manager,
            analyzer,
            &alias,
            FsEventKind::Change,
            EventOrigin::Linked(mtime),
            disk_watcher,
            &[],
          )
          .await
        {
          linked.push(events);
        }
      }
      merge_resolved(primary.into_iter().chain(linked))
    }
    EventOrigin::Injected => {
      // Virtual files can be absent even when a parent resolves through a link.
      let resolved = crate::link_resolver::LinkResolver::default().resolve(path);
      let physical = &resolved[0];
      if physical == path || manager.is_ignored_path(physical.as_ref()).await {
        return primary;
      }
      analyzer.invalidate_path(physical);
      let physical_events =
        process_accepted_event(manager, analyzer, physical, kind, origin, disk_watcher, &[]).await;
      merge_resolved(primary.into_iter().chain(physical_events))
    }
    EventOrigin::Scan | EventOrigin::Linked(_) => primary,
  }
}

// A target and its context aliases can report the same explicit file subscription.
fn merge_resolved(mut batches: impl Iterator<Item = ResolvedEvents>) -> Option<ResolvedEvents> {
  let first = batches.next()?;
  let Some(second) = batches.next() else {
    return Some(first);
  };
  let mut dependencies = UniqueEvents::default();
  let mut raw = UniqueEvents::default();
  let mut recovered = UniqueEvents::default();
  let mut context_removal = None;
  for batch in [first, second].into_iter().chain(batches) {
    for event in batch.dependencies {
      dependencies.push(event.path, event.kind);
    }
    for event in batch.raw {
      raw.push(event.path, event.kind);
    }
    for event in batch.recovered {
      recovered.push(event.path, event.kind);
    }
    context_removal = context_removal.or(batch.context_removal);
  }
  Some(ResolvedEvents {
    dependencies: dependencies.into_vec(),
    raw: raw.into_vec(),
    recovered: recovered.into_vec(),
    context_removal,
  })
}

fn invalidate_removed_directory(target: &EventTarget<'_>, disk: Option<&Arc<Mutex<DiskWatcher>>>) {
  if let (Some(disk), Some(parent)) = (disk, &target.owner) {
    disk
      .lock()
      .expect("lock disk watcher")
      .invalidate_removed_directory(&target.norm, parent);
  }
}

async fn process_accepted_event(
  manager: &Arc<WatcherManager>,
  analyzer: &Arc<RecommendedAnalyzer>,
  path: &InternedPath,
  kind: FsEventKind,
  origin: EventOrigin,
  disk_watcher: Option<&Arc<Mutex<DiskWatcher>>>,
  retargeted_links: &[LogicalPath],
) -> Option<ResolvedEvents> {
  let appeared = matches!(origin, EventOrigin::Disk { appeared: true, .. })
    || (matches!(origin, EventOrigin::Injected) && kind == FsEventKind::Create);
  let target = EventTarget::new(path);
  if matches!(origin, EventOrigin::Disk { .. }) && !is_relevant_disk_event(manager, &target) {
    return None;
  }

  // Watch the parent before lstat so a concurrent recreation either shows up
  // as a replacement below or queues a new event on the parent.
  if kind == FsEventKind::Remove
    && matches!(origin, EventOrigin::Disk { .. })
    && manager.follow_symlinks
    && manager.directories.get(&target.norm).is_some_and(|dw| {
      dw.logical_directories()
        .iter()
        .any(|logical| logical.normalized_dir() != target.norm)
        || dw.entry_subscribers().aliased_files().next().is_some()
    })
  {
    invalidate_removed_directory(&target, disk_watcher);
  }

  let explicit_remove = kind == FsEventKind::Remove && !matches!(origin, EventOrigin::Disk { .. });
  let initial_missing = explicit_remove && matches!(origin, EventOrigin::Scan);
  let classified = classify_event(manager, &target, kind, origin, initial_missing);
  let now = current_time();

  let (effective_kind, replaced_on_disk, entry) = match classified {
    ClassifiedEvent::Remove => {
      if matches!(origin, EventOrigin::Scan)
        && kind != FsEventKind::Remove
        && manager.is_ignored_path(target.path.as_ref()).await
      {
        return None;
      }
      return handle_remove_event(
        manager,
        analyzer,
        &target,
        retargeted_links,
        RemoveOptions {
          initial_missing,
          is_scan: matches!(origin, EventOrigin::Scan),
          is_disk: matches!(origin, EventOrigin::Disk { .. }),
          now,
        },
      );
    }
    ClassifiedEvent::Present {
      kind,
      replaced_on_disk,
      entry,
    } => {
      manager.clear_swept_absent_ancestors(&target.norm);
      (kind, replaced_on_disk, entry)
    }
  };

  if manager.follow_symlinks
    && !matches!(origin, EventOrigin::Scan | EventOrigin::Linked(_))
    && let Some(owner) = target.owner.as_ref()
    && manager
      .directories
      .get(owner)
      .is_some_and(|dw| dw.nested_watching && (entry.is_symlink || dw.links.is_some()))
  {
    let mut link_target = if entry.is_symlink
      && let Some(ContextLink::File(target)) =
        resolve_context_link(&os_dir_path(path), path, owner.as_path())
    {
      Some(target)
    } else {
      None
    };
    if let Some(FileLink::Resolved(target)) = &link_target
      && manager.is_ignored_path(target.as_path()).await
    {
      link_target = Some(FileLink::Ignored(target.clone()));
    }
    let parent = manager.directories.get_mut(owner).and_then(|mut dw| {
      if !dw.nested_watching {
        return None;
      }
      let parent = link_target
        .as_ref()
        .and_then(FileLink::watched_target)
        .and_then(DirectoryWatcher::owner);
      let link_changed = dw.update_link(&manager.links, path, link_target);
      if link_changed {
        // A replacement can carry the same mtime as the link it displaced.
        dw.clear_file(path, FileRecord::clear_present);
      }
      parent
    });
    if let (Some(disk), Some(dir)) = (disk_watcher, parent) {
      disk
        .lock()
        .expect("lock disk watcher")
        .watch_additional([dir]);
    }
  }
  if explicit_remove {
    clear_replaced_entry(manager, &target, matches!(origin, EventOrigin::Scan));
  }

  let retargeted = if (entry.is_symlink || appeared || replaced_on_disk)
    && matches!(origin, EventOrigin::Disk { .. } | EventOrigin::Injected)
    && let Some(owner) = &manager.file_link_owner
    && let Some(dir) = &target.owner
    && (manager
      .get(dir)
      .is_some_and(|dw| dw.entry_subscribers().has_explicit_file(path))
      || manager.directories.contains_key(&target.norm)
      || manager.has_descendant_dw(&target.norm))
  {
    let (done, result) = tokio::sync::oneshot::channel();
    let op = crate::WatcherOp::RefreshFileLink {
      path: path.clone(),
      is_symlink: entry.is_symlink,
      done,
    };
    owner.upgrade().is_some_and(|tx| tx.send(op).is_ok()) && result.await == Ok(true)
  } else {
    false
  };
  let needs_new_subdir_scan = match update_present_entry(manager, &target, &entry, origin, appeared)
  {
    PresentUpdate::Proceed { scan_new_subdir } => scan_new_subdir,
    PresentUpdate::Skip if retargeted => false,
    PresentUpdate::Skip => return None,
  };

  let mut recovery = RecoveryAccumulator::default();
  if needs_new_subdir_scan {
    scan_new_subdir(manager, &target.norm, disk_watcher, &mut recovery).await;
  }
  if entry.effective_dir {
    recover_absent_explicit_dirs(manager, &target.norm, disk_watcher, &mut recovery).await;
    if (appeared || replaced_on_disk) && !entry.is_symlink {
      recover_reappeared_subtrees(
        manager,
        &target.norm,
        needs_new_subdir_scan,
        replaced_on_disk && matches!(origin, EventOrigin::Disk { .. }),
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
    PresentPathKind::new(entry.is_dir, entry.is_symlink),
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

fn classify_event(
  manager: &WatcherManager,
  target: &EventTarget<'_>,
  kind: FsEventKind,
  origin: EventOrigin,
  initial_missing: bool,
) -> ClassifiedEvent {
  let Some(meta) = std::fs::symlink_metadata(os_dir_path(target.path).as_ref()).ok() else {
    return ClassifiedEvent::Remove;
  };
  let dangling_explicit_dir = initial_missing
    && meta.file_type().is_symlink()
    && !os_dir_path(&target.norm).is_dir()
    && manager
      .directories
      .get(&target.norm)
      .is_some_and(|dw| dw.has_explicit_directory_sub());
  if dangling_explicit_dir {
    return ClassifiedEvent::Remove;
  }
  let replaced_on_disk = kind == FsEventKind::Remove;
  let effective_kind = if replaced_on_disk {
    FsEventKind::Change
  } else {
    kind
  };
  ClassifiedEvent::Present {
    kind: effective_kind,
    replaced_on_disk,
    entry: PresentEntry::from_metadata(target.path, meta, origin),
  }
}

fn clear_replaced_entry(manager: &WatcherManager, target: &EventTarget<'_>, is_scan: bool) {
  let Some(owner_dir) = &target.owner else {
    return;
  };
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
