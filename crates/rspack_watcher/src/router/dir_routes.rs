use rspack_paths::{InternedPath, InternedPathSet};

use super::routes::{DirectorySubscribers, EntrySubscriberTable};
use crate::paths::LogicalPath;

/// Parent directories that forward changes from this directory upward.
///
/// Inline for 0 or 1 parent (zero heap allocation in the common tree case);
/// spills to a set only when multiple parent contexts share this target.
#[derive(Default)]
pub(crate) enum ForwardParents {
  #[default]
  Empty,
  Single(InternedPath),
  Many(Box<InternedPathSet>),
}

impl ForwardParents {
  pub(crate) fn is_empty(&self) -> bool {
    matches!(self, Self::Empty)
  }

  pub(crate) fn insert(&mut self, parent: InternedPath) -> bool {
    match self {
      Self::Empty => {
        *self = Self::Single(parent);
        true
      }
      Self::Single(existing) => {
        if *existing == parent {
          return false;
        }
        let mut set = InternedPathSet::default();
        set.insert(existing.clone());
        set.insert(parent);
        *self = Self::Many(Box::new(set));
        true
      }
      Self::Many(set) => set.insert(parent),
    }
  }

  pub(crate) fn remove(&mut self, parent: &InternedPath) -> bool {
    match self {
      Self::Empty => false,
      Self::Single(existing) => {
        if existing == parent {
          *self = Self::Empty;
          true
        } else {
          false
        }
      }
      Self::Many(set) => {
        if !set.remove(parent) {
          return false;
        }
        if set.is_empty() {
          *self = Self::Empty;
        } else if set.len() == 1 {
          let remaining = set.iter().next().expect("non-empty set").clone();
          *self = Self::Single(remaining);
        }
        true
      }
    }
  }

  pub(crate) fn clear(&mut self) {
    *self = Self::Empty;
  }

  pub(crate) fn primary(&self) -> Option<&InternedPath> {
    match self {
      Self::Empty => None,
      Self::Single(parent) => Some(parent),
      Self::Many(set) => set.iter().next(),
    }
  }

  pub(crate) fn for_each(&self, mut f: impl FnMut(&InternedPath)) {
    match self {
      Self::Empty => {}
      Self::Single(parent) => f(parent),
      Self::Many(set) => {
        for parent in set.iter() {
          f(parent);
        }
      }
    }
  }
}

/// Per-directory subscription routes co-located with [`crate::directory_watcher::DirectorySnapshot`]
/// inside a single `DashMap` shard entry (`DirectoryWatcher`).
///
/// Owns:
/// - `External` subscriptions: explicit directory subscribers (`dir_subscribers`)
///   and direct child entry subscribers (`entry_subscribers`).
/// - `Forward` edges: incoming parent directories (`forward_parents`) that
///   propagate changes upward, and paired non-lexical outgoing targets
///   (`outgoing_forwards`) for unwatch pruning and top-down aggregation.
#[derive(Default)]
pub(crate) struct DirRoutes {
  dir_subscribers: DirectorySubscribers,
  entry_subscribers: EntrySubscriberTable,
  forward_parents: ForwardParents,
  outgoing_forwards: Option<Box<InternedPathSet>>,
}

impl DirRoutes {
  pub(crate) fn dir_subscribers(&self) -> &DirectorySubscribers {
    &self.dir_subscribers
  }

  pub(crate) fn dir_subscribers_mut(&mut self) -> &mut DirectorySubscribers {
    &mut self.dir_subscribers
  }

  pub(crate) fn entry_subscribers(&self) -> &EntrySubscriberTable {
    &self.entry_subscribers
  }

  pub(crate) fn entry_subscribers_mut(&mut self) -> &mut EntrySubscriberTable {
    &mut self.entry_subscribers
  }

  pub(crate) fn has_explicit_directory_sub(&self) -> bool {
    !self.dir_subscribers.is_empty()
  }

  pub(crate) fn has_any_subscriber(&self) -> bool {
    !self.dir_subscribers.is_empty() || !self.entry_subscribers.is_empty()
  }

  pub(crate) fn logical_directories(&self) -> Vec<LogicalPath> {
    self.dir_subscribers.logical_paths()
  }

  pub(crate) fn min_directory_start_time(&self) -> Option<u64> {
    self.dir_subscribers.min_start_time()
  }

  pub(crate) fn has_forward_parents(&self) -> bool {
    !self.forward_parents.is_empty()
  }

  pub(crate) fn primary_forward_parent(&self) -> Option<&InternedPath> {
    self.forward_parents.primary()
  }

  pub(crate) fn add_forward_parent(&mut self, parent: InternedPath) -> bool {
    self.forward_parents.insert(parent)
  }

  pub(crate) fn remove_forward_parent(&mut self, parent: &InternedPath) -> bool {
    self.forward_parents.remove(parent)
  }

  pub(crate) fn clear_forward_parents(&mut self) {
    self.forward_parents.clear();
  }

  pub(crate) fn for_each_forward_parent(&self, f: impl FnMut(&InternedPath)) {
    self.forward_parents.for_each(f);
  }

  pub(crate) fn add_outgoing_forward(&mut self, target: InternedPath) -> bool {
    self
      .outgoing_forwards
      .get_or_insert_with(|| Box::new(InternedPathSet::default()))
      .insert(target)
  }

  pub(crate) fn remove_outgoing_forward(&mut self, target: &InternedPath) -> bool {
    let Some(set) = self.outgoing_forwards.as_mut() else {
      return false;
    };
    let removed = set.remove(target);
    if set.is_empty() {
      self.outgoing_forwards = None;
    }
    removed
  }

  pub(crate) fn take_outgoing_forwards(&mut self) -> Vec<InternedPath> {
    self
      .outgoing_forwards
      .take()
      .map_or_else(Vec::new, |set| set.into_iter().collect())
  }
}
