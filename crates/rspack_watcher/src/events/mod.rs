mod associations;
mod present;
mod recover;
mod remove;

use std::sync::Arc;

use associations::{PresentPathKind, UniqueEvents, collect_present_associations};
pub(crate) use present::PresentEntry;
use present::{PresentUpdate, update_present_entry};
pub(crate) use recover::{
  ProbedAbsentDir, ReappearedSubtreePlan, RecoveryAccumulator, collect_absent_explicit_candidates,
  collect_unreadable_recovery_dirs, plan_reappeared_subtrees, probe_absent_candidates,
  reattach_absent_explicit_dirs, recover_replaced_files,
};
use remove::{RemoveOptions, handle_remove_event};
use rspack_paths::InternedPath;
use rspack_util::time::current_time;

use crate::{
  FsEventKind, ResolvedEvents,
  analyzer::Analyzer,
  event_source::SharedEventSource,
  link_resolver::FileLink,
  paths::{LogicalPath, normalize_dir_path, owner_path},
  scan::pipeline::{EntryStatOutcome, EntryStatRequest},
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

impl EventOrigin {
  pub(crate) fn appeared(self, kind: FsEventKind) -> bool {
    matches!(self, Self::Disk { appeared: true })
      || (matches!(self, Self::Injected) && kind == FsEventKind::Create)
  }

  pub(crate) fn explicit_remove(self, kind: FsEventKind) -> bool {
    kind == FsEventKind::Remove && !matches!(self, Self::Disk { .. })
  }
}

struct EventTarget<'a> {
  path: &'a InternedPath,
  norm: InternedPath,
  owner: Option<InternedPath>,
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

pub(crate) enum ClassifiedEvent {
  Remove {
    missing_ancestors: Vec<InternedPath>,
  },
  Present {
    kind: FsEventKind,
    replaced_on_disk: bool,
    entry: PresentEntry,
    file_link: Option<FileLink>,
  },
}

pub(crate) struct PresentStepReady {
  pub(crate) needs_new_subdir_scan: bool,
  pub(crate) reappeared_dir: bool,
  pub(crate) effective_dir: bool,
  pub(crate) is_symlink: bool,
  pub(crate) effective_kind: FsEventKind,
  pub(crate) check_unreadable: bool,
  pub(crate) replaced_on_disk: bool,
  pub(crate) now: u64,
}

pub(crate) fn is_ignored_file_parent_candidate(
  manager: &WatcherManager,
  path: &InternedPath,
  kind: FsEventKind,
  appeared: bool,
) -> bool {
  manager.follow_symlinks
    && (appeared || kind == FsEventKind::Remove)
    && manager
      .get(path)
      .is_some_and(|dw| dw.entry_subscribers().aliased_files().next().is_some())
}

pub(crate) fn apply_ignored_file_parent_remove(
  manager: &WatcherManager,
  path: &InternedPath,
  kind: FsEventKind,
  event_source: Option<&SharedEventSource>,
) -> Option<ResolvedEvents> {
  let target = EventTarget::new(path);
  if kind == FsEventKind::Remove {
    invalidate_removed_directory(&target, event_source);
  }
  remove::remove_ignored_file_parent(manager, &target)
}

pub(crate) fn plan_ignored_file_parent_recovery(
  manager: &WatcherManager,
  path: &InternedPath,
  kind: FsEventKind,
  event_source: Option<&SharedEventSource>,
) -> ReappearedSubtreePlan {
  let target = EventTarget::new(path);
  if kind == FsEventKind::Remove {
    invalidate_removed_directory(&target, event_source);
  }
  plan_reappeared_subtrees(
    manager,
    &target.norm,
    false,
    kind == FsEventKind::Remove,
    event_source,
  )
}

pub(crate) fn finish_ignored_file_parent_recovery(
  recovery: RecoveryAccumulator,
) -> Option<ResolvedEvents> {
  (!recovery.dependencies.is_empty()).then(|| ResolvedEvents {
    dependencies: recovery.dependencies,
    raw: Vec::new(),
    recovered: recovery.recovered.into_vec(),
    context_removal: None,
  })
}

/// A target and its context aliases can report the same explicit file subscription.
pub(crate) fn merge_resolved(
  mut batches: impl Iterator<Item = ResolvedEvents>,
) -> Option<ResolvedEvents> {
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

/// Watch the parent before `lstat` so a concurrent recreation either shows up
/// as a replacement or queues a new event on the parent.
pub(crate) fn maybe_invalidate_removed_dir_before_stat(
  manager: &WatcherManager,
  path: &InternedPath,
  kind: FsEventKind,
  origin: EventOrigin,
  event_source: Option<&SharedEventSource>,
) {
  if kind == FsEventKind::Remove
    && matches!(origin, EventOrigin::Disk { .. })
    && manager.follow_symlinks
  {
    let target = EventTarget::new(path);
    if manager.directories.get(&target.norm).is_some_and(|dw| {
      dw.logical_directories()
        .iter()
        .any(|logical| logical.normalized_dir() != target.norm)
        || dw.entry_subscribers().aliased_files().next().is_some()
    }) {
      invalidate_removed_directory(&target, event_source);
    }
  }
}

pub(crate) fn build_entry_stat_request(
  manager: &WatcherManager,
  path: &InternedPath,
  origin: EventOrigin,
) -> EntryStatRequest {
  let owner = owner_path(path);
  let (is_watched_entry, resolve_context_file_link) = owner
    .as_ref()
    .and_then(|owner_dir| manager.directories.get(owner_dir))
    .map_or((false, false), |dw| {
      (
        dw.entry_subscribers().has_file_or_missing(path),
        manager.follow_symlinks
          && !matches!(origin, EventOrigin::Scan | EventOrigin::Linked(_))
          && dw.nested_watching,
      )
    });
  EntryStatRequest {
    dir_path: owner,
    entry_path: path.clone(),
    is_watched_entry,
    follow_symlinks: manager.follow_symlinks,
    resolve_context_file_link,
  }
}

pub(crate) fn classify_stat_outcome(
  manager: &WatcherManager,
  path: &InternedPath,
  kind: FsEventKind,
  _origin: EventOrigin,
  initial_missing: bool,
  outcome: EntryStatOutcome,
) -> Option<ClassifiedEvent> {
  let target = EventTarget::new(path);
  match outcome {
    EntryStatOutcome::Aborted => None,
    EntryStatOutcome::Missing { missing_ancestors } => {
      Some(ClassifiedEvent::Remove { missing_ancestors })
    }
    EntryStatOutcome::Present {
      is_dir,
      is_symlink,
      effective_dir,
      mtime,
      birthtime,
      file_link,
    } => {
      let dangling_explicit_dir = initial_missing
        && is_symlink
        && !effective_dir
        && manager
          .directories
          .get(&target.norm)
          .is_some_and(|dw| dw.has_explicit_directory_sub());
      if dangling_explicit_dir {
        return Some(ClassifiedEvent::Remove {
          missing_ancestors: Vec::new(),
        });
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
        entry: PresentEntry::new(is_dir, is_symlink, effective_dir, mtime, birthtime),
        file_link,
      })
    }
  }
}

pub(crate) fn apply_remove_classified(
  manager: &Arc<WatcherManager>,
  analyzer: &impl Analyzer,
  path: &InternedPath,
  origin: EventOrigin,
  initial_missing: bool,
  missing_ancestors: &[InternedPath],
  retargeted_links: &[LogicalPath],
) -> Option<ResolvedEvents> {
  let target = EventTarget::new(path);
  let now = current_time();
  handle_remove_event(
    manager,
    analyzer,
    &target,
    missing_ancestors,
    retargeted_links,
    RemoveOptions {
      initial_missing,
      is_scan: matches!(origin, EventOrigin::Scan),
      is_disk: matches!(origin, EventOrigin::Disk { .. }),
      now,
    },
  )
}

pub(crate) fn apply_present_before_refresh(
  manager: &WatcherManager,
  path: &InternedPath,
  origin: EventOrigin,
  explicit_remove: bool,
  entry_is_symlink: bool,
  file_link: Option<FileLink>,
  event_source: Option<&SharedEventSource>,
) {
  let target = EventTarget::new(path);
  manager.clear_swept_absent_ancestors(&target.norm);

  if manager.follow_symlinks
    && !matches!(origin, EventOrigin::Scan | EventOrigin::Linked(_))
    && let Some(owner) = target.owner.as_ref()
    && manager
      .directories
      .get(owner)
      .is_some_and(|dw| dw.nested_watching && (entry_is_symlink || dw.links.is_some()))
  {
    let parent = manager.directories.get_mut(owner).and_then(|mut dw| {
      if !dw.nested_watching {
        return None;
      }
      let parent = file_link
        .as_ref()
        .and_then(FileLink::watched_target)
        .and_then(owner_path);
      dw.update_link(&manager.links, path, entry_is_symlink, file_link);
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
}

pub(crate) fn needs_file_link_refresh(
  manager: &WatcherManager,
  path: &InternedPath,
  entry_is_symlink: bool,
  appeared: bool,
  replaced_on_disk: bool,
  origin: EventOrigin,
) -> bool {
  let target = EventTarget::new(path);
  manager.follow_symlinks
    && (entry_is_symlink || appeared || replaced_on_disk)
    && matches!(origin, EventOrigin::Disk { .. } | EventOrigin::Injected)
    && target.owner.as_ref().is_some_and(|dir| {
      manager
        .get(dir)
        .is_some_and(|dw| dw.entry_subscribers().has_explicit_file(path))
        || manager.directories.contains_key(&target.norm)
        || manager.has_descendant_dw(&target.norm)
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_present_after_refresh(
  manager: &Arc<WatcherManager>,
  path: &InternedPath,
  entry: &PresentEntry,
  effective_kind: FsEventKind,
  replaced_on_disk: bool,
  origin: EventOrigin,
  appeared: bool,
  retargeted: bool,
) -> Option<PresentStepReady> {
  let target = EventTarget::new(path);
  let now = current_time();
  let needs_new_subdir_scan = match update_present_entry(manager, &target, entry, origin, appeared)
  {
    PresentUpdate::Proceed { scan_new_subdir } => scan_new_subdir,
    PresentUpdate::Skip if retargeted => false,
    PresentUpdate::Skip => return None,
  };
  let reappeared_dir = entry.effective_dir && (appeared || replaced_on_disk) && !entry.is_symlink;
  let check_unreadable = entry.effective_dir
    && !reappeared_dir
    && !needs_new_subdir_scan
    && matches!(origin, EventOrigin::Disk { .. } | EventOrigin::Injected);
  Some(PresentStepReady {
    needs_new_subdir_scan,
    reappeared_dir,
    effective_dir: entry.effective_dir,
    is_symlink: entry.is_symlink,
    effective_kind,
    check_unreadable,
    replaced_on_disk,
    now,
  })
}

pub(crate) fn finalize_present_event(
  manager: &WatcherManager,
  analyzer: &impl Analyzer,
  path: &InternedPath,
  ready: &PresentStepReady,
  origin: EventOrigin,
  recovery: RecoveryAccumulator,
) -> Option<ResolvedEvents> {
  let target = EventTarget::new(path);
  let mut assoc = collect_present_associations(
    manager,
    target.path,
    &target.norm,
    PresentPathKind::new(ready.effective_dir, ready.is_symlink),
    ready.effective_kind,
    (!matches!(origin, EventOrigin::Scan)).then_some(ready.now),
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

pub(crate) fn is_relevant_disk_event(manager: &WatcherManager, path: &InternedPath) -> bool {
  let target = EventTarget::new(path);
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
