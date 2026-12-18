mod associations;
mod present;
mod recover;
mod remove;

use std::sync::Arc;

use associations::{PresentPathKind, UniqueEvents, collect_present_associations};
use present::{PresentEntry, PresentUpdate, update_present_entry};
use recover::{
  RecoveryAccumulator, recover_absent_explicit_dirs, recover_reappeared_subtrees,
  recover_unreadable_directory, scan_new_subdir,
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

/// Processes a single file system event directly against `WatcherManager`'s `DirGraph`.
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
    let has_aliased = manager.follow_symlinks && (appeared || kind == FsEventKind::Remove) && {
      let graph = manager.lock_graph();
      graph
        .get_dir(path)
        .is_some_and(|dw| dw.aliased_files(&graph.subs).next().is_some())
    };
    if !has_aliased {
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
      let aliases = manager.symlink_file_aliases(path);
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
    && {
      let graph = manager.lock_graph();
      graph.get_dir(&target.norm).is_some_and(|dw| {
        dw.logical_directories(&graph.subs)
          .iter()
          .any(|logical| logical.normalized_dir() != target.norm)
          || dw.aliased_files(&graph.subs).next().is_some()
      })
    }
  {
    invalidate_removed_directory(&target, event_source);
  }

  let explicit_remove = kind == FsEventKind::Remove && !matches!(origin, EventOrigin::Disk { .. });
  let initial_missing = explicit_remove && matches!(origin, EventOrigin::Scan);
  let classified = classify_event(manager, &target, kind, origin, initial_missing).await;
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
      manager
        .lock_graph()
        .clear_swept_absent_ancestors(&target.norm);
      (kind, replaced_on_disk, entry, file_link)
    }
  };

  if manager.follow_symlinks
    && !matches!(origin, EventOrigin::Scan | EventOrigin::Linked(_))
    && let Some(owner) = target.owner.as_ref()
  {
    let parent_watch_dir = {
      let mut graph = manager.lock_graph();
      if let Some(owner_id) = graph.get_dir_id(owner)
        && graph.dirs[owner_id].nested_watching
        && (entry.is_symlink || !graph.dirs[owner_id].symlink_file_targets.is_empty())
      {
        graph.update_symlink_file_target(owner_id, path, entry.is_symlink, file_link)
      } else {
        None
      }
    };
    if let (Some(event_source), Some(dir)) = (event_source, parent_watch_dir) {
      event_source
        .lock()
        .expect("lock event source")
        .watch_additional(std::slice::from_ref(&dir));
    }
  }
  if explicit_remove {
    clear_replaced_entry(manager, &target, matches!(origin, EventOrigin::Scan));
  }

  let needs_refresh = (entry.is_symlink || appeared || replaced_on_disk)
    && matches!(origin, EventOrigin::Disk { .. } | EventOrigin::Injected)
    && manager.file_link_owner.is_some()
    && target.owner.as_ref().is_some_and(|dir| {
      let graph = manager.lock_graph();
      graph
        .get_dir(dir)
        .is_some_and(|dw| dw.has_explicit_file(&graph.subs, path))
        || graph.contains_dir(&target.norm)
        || graph.has_descendant_dir(&target.norm)
    });
  let retargeted = if needs_refresh && let Some(owner) = &manager.file_link_owner {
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
  let needs_new_subdir_scan = match update_present_entry(manager, &target, &entry, origin, appeared)
  {
    PresentUpdate::Proceed { scan_new_subdir } => scan_new_subdir,
    PresentUpdate::Skip if retargeted => false,
    PresentUpdate::Skip => return None,
  };

  let mut recovery = RecoveryAccumulator::default();
  if needs_new_subdir_scan {
    scan_new_subdir(manager, &target.norm, event_source, &mut recovery).await;
  }
  if entry.effective_dir {
    let attempted_absent_self =
      recover_absent_explicit_dirs(manager, &target.norm, event_source, &mut recovery).await;
    if (appeared || replaced_on_disk) && !entry.is_symlink {
      recover_reappeared_subtrees(
        manager,
        &target.norm,
        needs_new_subdir_scan,
        replaced_on_disk && matches!(origin, EventOrigin::Disk { .. }),
        event_source,
        &mut recovery,
      )
      .await;
    } else if !needs_new_subdir_scan
      && !attempted_absent_self
      && matches!(origin, EventOrigin::Disk { .. } | EventOrigin::Injected)
    {
      recover_unreadable_directory(manager, &target.norm, event_source, &mut recovery).await;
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
) -> ClassifiedEvent {
  let (is_watched_entry, resolve_context_file_link) =
    target.owner.as_ref().map_or((false, false), |owner| {
      let graph = manager.lock_graph();
      graph.get_dir(owner).map_or((false, false), |dw| {
        (
          dw.has_entry_sub(&graph.subs, target.path),
          graph.follow_symlinks
            && !matches!(origin, EventOrigin::Scan | EventOrigin::Linked(_))
            && dw.nested_watching,
        )
      })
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
    EntryStatOutcome::Missing => ClassifiedEvent::Remove,
    EntryStatOutcome::Present {
      is_dir,
      is_symlink,
      effective_dir,
      mtime,
      birthtime,
      file_link,
    } => {
      let dangling_explicit_dir = initial_missing && is_symlink && !effective_dir && {
        let graph = manager.lock_graph();
        graph
          .get_dir(&target.norm)
          .is_some_and(|dw| dw.has_explicit_directory_sub(&graph.subs))
      };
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
        entry: PresentEntry::new(is_dir, is_symlink, effective_dir, mtime, birthtime),
        file_link,
      }
    }
  }
}

fn clear_replaced_entry(manager: &WatcherManager, target: &EventTarget<'_>, is_scan: bool) {
  let Some(owner_dir) = &target.owner else {
    return;
  };
  let mut graph = manager.lock_graph();
  let Some(owner_id) = graph.get_dir_id(owner_dir) else {
    return;
  };
  {
    let dw = &mut graph.dirs[owner_id];
    if is_scan {
      dw.clear_file(target.path, FileRecord::clear_absent);
    } else {
      dw.clear_file(target.path, |rec| {
        rec.time = None;
        rec.reported = ReportedBaseline::Unknown;
      });
    }
  }
  graph.teardown_if_unreferenced(owner_id);
}

fn is_relevant_disk_event(manager: &WatcherManager, target: &EventTarget<'_>) -> bool {
  let graph = manager.lock_graph();
  if !graph.absent_dirs.is_empty()
    || graph.get_dir(&target.norm).is_some_and(|dw| {
      dw.is_active_directory(&graph.subs)
        || dw.has_missing_dir_sub(&graph.subs)
        || dw.has_any_entry_subscriber(&graph.subs)
        || dw.parent_guard.is_some()
    })
  {
    return true;
  }
  if let Some(owner_dir) = target.owner.as_ref()
    && let Some(dw) = graph.get_dir(owner_dir)
    && (dw.nested_watching
      || dw.has_entry_sub(&graph.subs, target.path)
      || dw.has_parent_guard_for(&graph.subs, &target.norm)
      || dw.directories.contains_key(&target.norm)
      || dw.files.contains_key(target.path)
      || !dw.scan().is_initial())
  {
    return true;
  }
  for ancestor_path in target.path.ancestors().skip(1) {
    let ancestor = normalize_dir_path(&InternedPath::from(ancestor_path));
    if graph
      .get_dir(&ancestor)
      .is_some_and(|dw| dw.is_active_directory(&graph.subs) || dw.has_missing_dir_sub(&graph.subs))
    {
      return true;
    }
    if let Some(ancestor_owner) = owner_path(&ancestor)
      && graph
        .get_dir(&ancestor_owner)
        .is_some_and(|dw| dw.has_missing(&graph.subs, &ancestor))
    {
      return true;
    }
  }
  // Allow moves/removals of an unwatched ancestor directory containing a DirNode in O(1).
  graph.has_descendant_dir(&target.norm)
}
