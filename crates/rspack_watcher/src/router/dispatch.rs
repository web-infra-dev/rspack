use rspack_paths::{InternedPath, InternedPathSet};

use super::{Delivery, DeliveryRole, ObservationScope, PresentObservation};
use crate::{
  FsEventKind,
  directory_watcher::DirectoryWatcher,
  watcher_manager::{WatcherManager, normalize_dir_path},
};

/// Synchronous subscription router over `WatcherManager`'s co-located `DirSlot`
/// table (`DirectoryWatcher`).
///
/// Phase 1 routes explicit `External` subscriptions (`Directory`, `Entry`,
/// `Missing`) while keeping `DirectorySnapshot` free of `LogicalPath` state.
/// Phase 2 extends this router with `Forward` edges and worklist propagation.
pub(crate) struct SubscriptionRouter<'a> {
  manager: &'a WatcherManager,
}

impl<'a> SubscriptionRouter<'a> {
  pub(crate) fn new(manager: &'a WatcherManager) -> Self {
    Self { manager }
  }

  /// Routes a confirmed-present observation (`lstat` succeeded) to all matching
  /// direct and ancestor subscribers, updating `last_watch_event` in place.
  pub(crate) fn deliver_present(
    &self,
    obs: &PresentObservation<'_>,
    mut emit: impl FnMut(Delivery),
  ) {
    if obs.effective_dir
      && let Some(mut slot) = self.manager.directories.get_mut(obs.norm)
    {
      if let Some(ts) = obs.watch_event_time {
        slot.snapshot_mut().mark_watch_event(ts);
      }
      if slot.routes().has_explicit_directory_sub() {
        for logical in slot.routes().logical_directories() {
          emit(Delivery {
            logical,
            role: DeliveryRole::Directory,
            scope: ObservationScope::Direct,
            kind: obs.kind,
          });
        }
      }
    }

    if let Some(owner_dir) = DirectoryWatcher::owner(obs.target)
      && let Some(slot) = self.manager.directories.get(&owner_dir)
    {
      let include_file = !(obs.effective_dir && !obs.is_symlink);
      for logical in slot
        .routes()
        .entry_subscribers()
        .file_or_missing_logical_paths(obs.target, include_file, true)
      {
        emit(Delivery {
          logical,
          role: DeliveryRole::Entry,
          scope: ObservationScope::Direct,
          kind: obs.kind,
        });
      }
    }

    for ancestor_path in obs.target.ancestors().skip(1) {
      let ancestor = normalize_dir_path(&InternedPath::from(ancestor_path));
      self.deliver_ancestor(
        &ancestor,
        FsEventKind::Change,
        obs.watch_event_time,
        &mut emit,
      );
    }
  }

  /// Routes a direct removal observation on `norm` to its explicit directory
  /// subscribers, honoring `initial_missing` masking by parent missing entries.
  pub(crate) fn deliver_direct_directory_removal(
    &self,
    norm: &InternedPath,
    initial_missing: bool,
    mut emit: impl FnMut(Delivery),
  ) {
    let parent_missing_logicals = if initial_missing {
      self.manager.parent_missing_logical_paths(norm)
    } else {
      InternedPathSet::default()
    };

    if let Some(slot) = self.manager.directories.get(norm)
      && slot.routes().has_explicit_directory_sub()
    {
      for logical in slot.routes().logical_directories() {
        if initial_missing && parent_missing_logicals.contains(&logical.normalized_dir()) {
          continue;
        }
        emit(Delivery {
          logical,
          role: DeliveryRole::Directory,
          scope: ObservationScope::Direct,
          kind: FsEventKind::Remove,
        });
      }
    }
  }

  /// Routes a bubbled observation at `ancestor` to explicit directory
  /// subscribers on `ancestor` and missing subscribers on `ancestor`'s parent.
  pub(crate) fn deliver_ancestor(
    &self,
    ancestor: &InternedPath,
    kind: FsEventKind,
    watch_event_time: Option<u64>,
    mut emit: impl FnMut(Delivery),
  ) {
    if let Some(mut slot) = self.manager.directories.get_mut(ancestor) {
      if let Some(now) = watch_event_time
        && slot.is_active_directory()
      {
        slot.snapshot_mut().mark_watch_event(now);
      }
      if slot.routes().has_explicit_directory_sub() {
        for logical in slot.routes().logical_directories() {
          emit(Delivery {
            logical,
            role: DeliveryRole::Directory,
            scope: ObservationScope::Bubbled,
            kind,
          });
        }
      }
    }

    if let Some(ancestor_owner) = DirectoryWatcher::owner(ancestor)
      && let Some(parent_slot) = self.manager.directories.get(&ancestor_owner)
    {
      for logical in parent_slot
        .routes()
        .entry_subscribers()
        .file_or_missing_logical_paths(ancestor, false, true)
      {
        emit(Delivery {
          logical,
          role: DeliveryRole::Missing,
          scope: ObservationScope::Bubbled,
          kind,
        });
      }
    }
  }
}
