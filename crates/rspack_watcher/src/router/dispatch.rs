use std::collections::VecDeque;

use rspack_paths::{InternedPath, InternedPathSet};

use super::{Delivery, DeliveryRole, ObservationScope, PresentObservation};
use crate::{FsEventKind, directory_watcher::DirectoryWatcher, watcher_manager::WatcherManager};

const SMALL_VISITED_LIMIT: usize = 16;

/// Inline cycle/duplicate guard for synchronous worklist propagation.
/// Avoids heap `HashSet` allocation on common shallow directory chains.
#[derive(Default)]
struct SmallVisited {
  small: Vec<InternedPath>,
  large: Option<InternedPathSet>,
}

impl SmallVisited {
  fn insert(&mut self, path: InternedPath) -> bool {
    if let Some(large) = &mut self.large {
      return large.insert(path);
    }
    if self.small.contains(&path) {
      return false;
    }
    if self.small.len() >= SMALL_VISITED_LIMIT {
      let mut set: InternedPathSet = self.small.drain(..).collect();
      set.insert(path);
      self.large = Some(set);
    } else {
      self.small.push(path);
    }
    true
  }
}

/// Synchronous subscription router over `WatcherManager`'s co-located `DirSlot`
/// table (`DirectoryWatcher`).
///
/// Propagates `Observation`s across `External` subscriptions, multi-parent
/// `Forward` edges, and canonical directory symlink aliases via a cycle-safe
/// worklist.
pub(crate) struct SubscriptionRouter<'a> {
  manager: &'a WatcherManager,
}

impl<'a> SubscriptionRouter<'a> {
  pub(crate) fn new(manager: &'a WatcherManager) -> Self {
    Self { manager }
  }

  /// Routes a confirmed-present observation (`lstat` succeeded) to all matching
  /// direct subscribers and upstream `Forward`/lexical ancestors, updating
  /// `last_watch_event` in place.
  pub(crate) fn deliver_present(
    &self,
    obs: &PresentObservation<'_>,
    mut emit: impl FnMut(Delivery),
  ) {
    self.deliver_present_dyn(obs, &mut emit);
  }

  #[inline(never)]
  fn deliver_present_dyn(&self, obs: &PresentObservation<'_>, emit: &mut dyn FnMut(Delivery)) {
    let mut seed_parents = Vec::new();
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
      slot.routes().for_each_forward_parent(|parent| {
        seed_parents.push(parent.clone());
      });
      if let Some(target) = slot.routes().symlink_target() {
        seed_parents.push(target.clone());
      }
    }

    if let Some(owner_dir) = DirectoryWatcher::owner(obs.target) {
      if let Some(slot) = self.manager.directories.get(&owner_dir) {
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
        slot.routes().for_each_entry_forward(obs.target, |parent| {
          seed_parents.push(parent.clone());
        });
      }
      seed_parents.push(owner_dir);
    }

    self.propagate_bubbled_changes(Some(obs.norm), seed_parents, obs.watch_event_time, emit);
  }

  /// Routes a direct removal observation on `norm` to its explicit directory
  /// subscribers, honoring `initial_missing` masking by parent missing entries.
  pub(crate) fn deliver_direct_directory_removal(
    &self,
    norm: &InternedPath,
    initial_missing: bool,
    mut emit: impl FnMut(Delivery),
  ) {
    self.deliver_direct_directory_removal_dyn(norm, initial_missing, &mut emit);
  }

  #[inline(never)]
  fn deliver_direct_directory_removal_dyn(
    &self,
    norm: &InternedPath,
    initial_missing: bool,
    emit: &mut dyn FnMut(Delivery),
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

  /// Routes a single removed ancestor node without advancing further upward
  /// (used while `events/remove.rs` checks disk existence along lexical ancestors).
  pub(crate) fn deliver_removed_ancestor(
    &self,
    ancestor: &InternedPath,
    mut emit: impl FnMut(Delivery),
  ) {
    self.deliver_ancestor_node(ancestor, FsEventKind::Remove, None, &mut emit, &mut |_| {});
  }

  /// Propagates bubbled `Change` observations from `seeds` across `Forward`
  /// parent edges, canonical symlink aliases, and lexical ancestors via a
  /// cycle-safe worklist.
  pub(crate) fn deliver_bubbled_changes(
    &self,
    seeds: Vec<InternedPath>,
    watch_event_time: Option<u64>,
    mut emit: impl FnMut(Delivery),
  ) {
    self.propagate_bubbled_changes(None, seeds, watch_event_time, &mut emit);
  }

  #[inline(never)]
  fn propagate_bubbled_changes(
    &self,
    exclude_self: Option<&InternedPath>,
    seeds: Vec<InternedPath>,
    watch_event_time: Option<u64>,
    emit: &mut dyn FnMut(Delivery),
  ) {
    let mut visited = SmallVisited::default();
    if let Some(self_norm) = exclude_self {
      visited.insert(self_norm.clone());
    }
    let mut queue = VecDeque::new();
    for seed in seeds {
      if visited.insert(seed.clone()) {
        queue.push_back(seed);
      }
    }

    while let Some(ancestor) = queue.pop_front() {
      let mut enqueue = |next_parent: InternedPath| {
        if visited.insert(next_parent.clone()) {
          queue.push_back(next_parent);
        }
      };
      self.deliver_ancestor_node(
        &ancestor,
        FsEventKind::Change,
        watch_event_time,
        emit,
        &mut enqueue,
      );
    }
  }

  #[inline(never)]
  fn deliver_ancestor_node(
    &self,
    ancestor: &InternedPath,
    kind: FsEventKind,
    watch_event_time: Option<u64>,
    emit: &mut dyn FnMut(Delivery),
    enqueue_parent: &mut dyn FnMut(InternedPath),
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
      slot.routes().for_each_forward_parent(|parent| {
        enqueue_parent(parent.clone());
      });
      if let Some(target) = slot.routes().symlink_target() {
        enqueue_parent(target.clone());
      }
    }

    if let Some(ancestor_owner) = DirectoryWatcher::owner(ancestor) {
      if let Some(parent_slot) = self.manager.directories.get(&ancestor_owner) {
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
      enqueue_parent(ancestor_owner);
    }
  }
}
