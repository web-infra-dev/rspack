mod associations;
mod present;
mod recover;
mod remove;

use std::sync::Arc;

use associations::{PresentPathKind, collect_present_associations};
use present::{PresentEntry, PresentUpdate, update_present_entry};
use recover::{
  RecoveryAccumulator, recover_absent_explicit_dirs, recover_dangling_context_symlinks,
  recover_reappeared_subtrees, scan_new_subdirs,
};
use remove::{RemoveOptions, handle_remove_event};
use rspack_paths::InternedPath;
use rspack_util::time::current_time;

use crate::{
  FsEventKind, ResolvedEvents,
  analyzer::{Analyzer, RecommendedAnalyzer},
  directory_watcher::DirectoryWatcher,
  scan::DirWatchHook,
  subscriptions::SubscriptionState,
  time::{FileRecord, ReportedBaseline},
  watcher_manager::{WatcherManager, normalize_dir_path, os_dir_path},
};

#[derive(Clone, Copy)]
pub(crate) enum EventOrigin {
  Disk { appeared: bool },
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

pub(crate) struct ProcessedEvent {
  pub(crate) resolved: Option<ResolvedEvents>,
  pub(crate) refresh_symlink: Option<InternedPath>,
}

impl ProcessedEvent {
  fn empty() -> Self {
    Self {
      resolved: None,
      refresh_symlink: None,
    }
  }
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
  watch_hook: Option<&dyn DirWatchHook>,
  symlink_state: Option<&SubscriptionState>,
) -> ProcessedEvent {
  let appeared = matches!(origin, EventOrigin::Disk { appeared: true })
    || (matches!(origin, EventOrigin::Injected) && kind == FsEventKind::Create);

  let target = EventTarget::new(path);
  if !matches!(origin, EventOrigin::Scan) && manager.is_ignored_path(target.path.as_ref()).await {
    return ProcessedEvent::empty();
  }

  if matches!(origin, EventOrigin::Disk { .. }) && !is_relevant_disk_event(manager, &target) {
    return ProcessedEvent::empty();
  }

  let explicit_remove = kind == FsEventKind::Remove && !matches!(origin, EventOrigin::Disk { .. });
  let initial_missing = explicit_remove && matches!(origin, EventOrigin::Scan);
  let classified = classify_event(manager, &target, kind, initial_missing);
  let now = current_time();

  let (effective_kind, replaced_on_disk, entry) = match classified {
    ClassifiedEvent::Remove => {
      if matches!(origin, EventOrigin::Scan)
        && kind != FsEventKind::Remove
        && manager.is_ignored_path(target.path.as_ref()).await
      {
        return ProcessedEvent::empty();
      }
      let refresh_symlink = (!matches!(origin, EventOrigin::Scan)
        && symlink_state.is_some_and(|s| s.needs_symlink_refresh(&target.norm, false)))
      .then(|| target.norm.clone());
      let outcome = handle_remove_event(
        manager,
        analyzer,
        &target,
        RemoveOptions {
          initial_missing,
          is_scan: matches!(origin, EventOrigin::Scan),
          now,
        },
      );
      if let Some(hook) = watch_hook
        && !outcome.symlink_watch_targets.is_empty()
      {
        hook.watch_symlink_targets(&outcome.symlink_watch_targets);
      }
      return ProcessedEvent {
        resolved: outcome.resolved,
        refresh_symlink,
      };
    }
    ClassifiedEvent::Present {
      kind,
      replaced_on_disk,
      entry,
    } => (kind, replaced_on_disk, entry),
  };

  let refresh_symlink = (!matches!(origin, EventOrigin::Scan)
    && symlink_state.is_some_and(|s| s.needs_symlink_refresh(&target.norm, entry.is_symlink)))
  .then(|| target.norm.clone());

  if explicit_remove {
    clear_replaced_entry(manager, &target, matches!(origin, EventOrigin::Scan));
  }

  let PresentUpdate::Proceed {
    scan_dirs,
    attach_events,
    symlink_watch_targets,
  } = update_present_entry(manager, &target, &entry, origin, appeared).await
  else {
    return ProcessedEvent {
      resolved: None,
      refresh_symlink,
    };
  };

  if let Some(hook) = watch_hook
    && !symlink_watch_targets.is_empty()
  {
    hook.watch_symlink_targets(&symlink_watch_targets);
  }

  let mut recovery = RecoveryAccumulator::default();
  if !attach_events.is_empty() {
    let scanned = attach_events
      .into_iter()
      .map(|(path, kind)| crate::scan::ScannedEvent { path, kind })
      .collect();
    recovery.record_scanned(manager, scanned);
  }
  let already_scanned_self = scan_dirs.contains(&target.norm);
  if !scan_dirs.is_empty() {
    scan_new_subdirs(manager, scan_dirs, watch_hook, &mut recovery).await;
  }
  recover_dangling_context_symlinks(manager, &target.norm, watch_hook, &mut recovery).await;
  if entry.effective_dir {
    recover_absent_explicit_dirs(manager, &target.norm, watch_hook, &mut recovery).await;
    let reappeared_absent = manager
      .directories
      .get(&target.norm)
      .is_some_and(|dw| !dw.exists_on_disk);
    if (appeared || replaced_on_disk || reappeared_absent) && !entry.is_symlink {
      recover_reappeared_subtrees(
        manager,
        &target.norm,
        already_scanned_self,
        watch_hook,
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

  let resolved =
    (!assoc.dependencies.is_empty() || !recovery.recovered.is_empty()).then(|| ResolvedEvents {
      dependencies: assoc.dependencies,
      raw: assoc.raw,
      recovered: recovery.recovered.into_vec(),
      context_removal: None,
    });
  ProcessedEvent {
    resolved,
    refresh_symlink,
  }
}

fn classify_event(
  manager: &WatcherManager,
  target: &EventTarget<'_>,
  kind: FsEventKind,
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
    entry: PresentEntry::from_metadata(target.path, meta),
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
    || manager.directories.contains_key(&target.norm)
    || manager.has_dangling_symlink_at_or_below(&target.norm)
  {
    return true;
  }
  if let Some(owner_dir) = target.owner.as_ref()
    && let Some(dw) = manager.directories.get(owner_dir)
    && (dw.nested_watching
      || dw
        .routes()
        .entry_subscribers()
        .has_file_or_missing(target.path)
      || dw.routes().has_entry_forward(target.path)
      || dw.has_parent_watch_target(&target.norm)
      || dw.has_subdir(&target.norm)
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
        .is_some_and(|dw| dw.routes().entry_subscribers().has_missing(&ancestor))
    {
      return true;
    }
  }
  // Allow moves/removals of an unwatched ancestor directory containing a DW in O(1).
  manager.has_descendant_dw(&target.norm)
}
