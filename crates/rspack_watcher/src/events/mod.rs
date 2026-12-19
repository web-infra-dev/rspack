mod associations;
mod present;
mod recover;
mod remove;

use std::sync::Arc;

use associations::{PresentPathKind, UniqueEvents, collect_present_associations};
use present::{PresentEntry, PresentUpdate, update_present_entry};
use recover::{
  RecoveryAccumulator, recover_absent_explicit_dirs, recover_reappeared_subtrees,
  recover_unreadable_directories, scan_new_subdir,
};
use remove::{RemoveOptions, handle_remove_event};
use rspack_paths::InternedPath;
use rspack_util::time::current_time;

use crate::{
  FsEvent, FsEventKind, ResolvedEvents,
  analyzer::Analyzer,
  event_source::SharedEventSource,
  link_resolver::FileLink,
  paths::{LogicalPath, normalize_dir_path, os_dir_path, owner_path},
  scan::pipeline::{EntryStatOutcome, EntryStatRequest, stat_entry},
  time::{FileRecord, ReportedBaseline},
  watcher_manager::WatcherManager,
};

#[derive(Clone, Copy)]
pub(crate) enum EventOrigin {
  Disk { appeared: bool },
  Linked(Option<std::time::SystemTime>),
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
      owner: owner_path(path),
    }
  }
}

enum ClassifiedEvent {
  Remove,
  Present {
    kind: FsEventKind,
    replaced_on_disk: bool,
    entry: PresentEntry,
    file_link: Option<FileLink>,
  },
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
  analyzer: &impl Analyzer,
  event: &FsEvent,
  origin: EventOrigin,
  event_source: Option<&SharedEventSource>,
  retargeted_links: &[LogicalPath],
) -> Option<ResolvedEvents> {
  let path = &event.path;
  let kind = event.kind;
  if !matches!(origin, EventOrigin::Scan) && manager.is_ignored_path(path.as_ref()).await {
    // An exact directory ignore can still allow explicit files inside it.
    let EventOrigin::Disk { appeared } = origin else {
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
      invalidate_removed_directory(&target, event_source);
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
      event_source,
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
    event_source,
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
      let mtime = match os_dir_path(path).metadata() {
        Ok(meta) => {
          let Some(time) = crate::time::metadata_mtime(&meta) else {
            return primary;
          };
          Some(time)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return primary,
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
            event_source,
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
        process_accepted_event(manager, analyzer, physical, kind, origin, event_source, &[]).await;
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
    dependencies.extend(batch.dependencies);
    raw.extend(batch.raw);
    recovered.extend(batch.recovered);
    context_removal = context_removal.or(batch.context_removal);
  }
  Some(ResolvedEvents {
    dependencies: dependencies.into_vec(),
    raw: raw.into_vec(),
    recovered: recovered.into_vec(),
    context_removal,
  })
}

fn invalidate_removed_directory(
  target: &EventTarget<'_>,
  event_source: Option<&SharedEventSource>,
) {
  if let (Some(event_source), Some(parent)) = (event_source, &target.owner) {
    event_source
      .lock()
      .expect("lock event source")
      .invalidate_removed_directory(&target.norm, parent);
  }
}

async fn process_accepted_event(
  manager: &Arc<WatcherManager>,
  analyzer: &impl Analyzer,
  path: &InternedPath,
  kind: FsEventKind,
  origin: EventOrigin,
  event_source: Option<&SharedEventSource>,
  retargeted_links: &[LogicalPath],
) -> Option<ResolvedEvents> {
  let appeared = matches!(origin, EventOrigin::Disk { appeared: true })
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
    invalidate_removed_directory(&target, event_source);
  }

  let explicit_remove = kind == FsEventKind::Remove && !matches!(origin, EventOrigin::Disk { .. });
  let initial_missing = explicit_remove && matches!(origin, EventOrigin::Scan);
  let classified = classify_event(manager, &target, kind, origin, initial_missing).await?;
  let now = current_time();

  let (effective_kind, replaced_on_disk, entry, file_link) = match classified {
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
      file_link,
    } => {
      manager.clear_swept_absent_ancestors(&target.norm);
      (kind, replaced_on_disk, entry, file_link)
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
    let parent = manager.directories.get_mut(owner).and_then(|mut dw| {
      if !dw.nested_watching {
        return None;
      }
      let parent = file_link
        .as_ref()
        .and_then(FileLink::watched_target)
        .and_then(owner_path);
      dw.update_link(&manager.links, path, entry.is_symlink, file_link);
      parent
    });
    if let (Some(event_source), Some(dir)) = (event_source, parent) {
      event_source
        .lock()
        .expect("lock event source")
        .watch_additional(std::slice::from_ref(&dir));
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
    let op = crate::actor::ActorMsg::RefreshFileLink {
      path: path.clone(),
      is_symlink: entry.is_symlink,
      done,
    };
    owner.send(op) && result.await == Ok(true)
  } else {
    false
  };
  let scan_new_target = match update_present_entry(manager, &target, &entry, origin, appeared) {
    PresentUpdate::Proceed { scan_new_subdir } => scan_new_subdir,
    PresentUpdate::Skip if retargeted => None,
    PresentUpdate::Skip => return None,
  };

  let mut recovery = RecoveryAccumulator::default();
  let needs_new_subdir_scan = scan_new_target.is_some();
  if let Some((dir_to_scan, is_external_watch)) = scan_new_target {
    if is_external_watch && let Some(es) = event_source {
      crate::scan::DirWatchHook::watch_external(es.as_ref(), std::slice::from_ref(&dir_to_scan));
    }
    scan_new_subdir(manager, &dir_to_scan, event_source, &mut recovery).await;
  }
  if entry.effective_dir {
    let reappeared_dir = (appeared || replaced_on_disk) && !entry.is_symlink;
    if !reappeared_dir
      && !needs_new_subdir_scan
      && matches!(origin, EventOrigin::Disk { .. } | EventOrigin::Injected)
    {
      recover_unreadable_directories(manager, &target.norm, event_source, &mut recovery).await;
    }
    recover_absent_explicit_dirs(manager, &target.norm, event_source, &mut recovery).await;
    if reappeared_dir {
      recover_reappeared_subtrees(
        manager,
        &target.norm,
        needs_new_subdir_scan,
        replaced_on_disk && matches!(origin, EventOrigin::Disk { .. }),
        event_source,
        &mut recovery,
      )
      .await;
    }
  }

  let mut assoc = collect_present_associations(
    manager,
    target.path,
    &target.norm,
    PresentPathKind::new(entry.effective_dir, entry.is_symlink),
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

#[inline(never)]
async fn classify_event(
  manager: &WatcherManager,
  target: &EventTarget<'_>,
  kind: FsEventKind,
  origin: EventOrigin,
  initial_missing: bool,
) -> Option<ClassifiedEvent> {
  let (is_watched_entry, resolve_context_file_link) = target
    .owner
    .as_ref()
    .and_then(|owner| manager.directories.get(owner))
    .map_or((false, false), |dw| {
      (
        dw.entry_subscribers().has_file_or_missing(target.path),
        manager.follow_symlinks
          && !matches!(origin, EventOrigin::Scan | EventOrigin::Linked(_))
          && dw.nested_watching,
      )
    });
  let outcome = stat_entry(
    EntryStatRequest {
      dir_path: target.owner.clone(),
      entry_path: target.path.clone(),
      is_watched_entry,
      follow_symlinks: manager.follow_symlinks,
      resolve_context_file_link,
    },
    &manager.ignored,
  )
  .await;
  match outcome {
    EntryStatOutcome::Aborted => None,
    EntryStatOutcome::Missing => Some(ClassifiedEvent::Remove),
    EntryStatOutcome::Present {
      is_dir,
      is_symlink,
      effective_dir,
      mtime,
      birthtime,
      file_link,
      dir_link_real_path,
    } => {
      let dangling_explicit_dir = initial_missing
        && is_symlink
        && !effective_dir
        && manager
          .directories
          .get(&target.norm)
          .is_some_and(|dw| dw.has_explicit_directory_sub());
      if dangling_explicit_dir {
        return Some(ClassifiedEvent::Remove);
      }
      let replaced_on_disk = kind == FsEventKind::Remove;
      let effective_kind = if replaced_on_disk {
        FsEventKind::Change
      } else {
        kind
      };
      Some(ClassifiedEvent::Present {
        kind: effective_kind,
        replaced_on_disk,
        entry: PresentEntry::new(
          is_dir,
          is_symlink,
          effective_dir,
          mtime,
          birthtime,
          dir_link_real_path,
        ),
        file_link,
      })
    }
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
  if !manager.absent_dws.is_empty()
    || !manager.unreadable_dws.is_empty()
    || manager.directories.contains_key(&target.norm)
  {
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
    if let Some(ancestor_owner) = owner_path(&ancestor)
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
