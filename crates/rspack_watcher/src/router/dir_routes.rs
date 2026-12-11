use rspack_paths::{InternedPath, InternedPathSet};
use rspack_util::fx_hash::FxHashMap;

use super::routes::{DirectorySubscribers, EntrySubscriberTable};
use crate::{directory_watcher::DirectoryWatcher, paths::LogicalPath};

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

  pub(crate) fn contains(&self, parent: &InternedPath) -> bool {
    match self {
      Self::Empty => false,
      Self::Single(existing) => existing == parent,
      Self::Many(set) => set.contains(parent),
    }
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
  /// Incoming file-level `Forward` edges: canonical target file in this
  /// directory -> upstream context directories containing a symlink to it.
  entry_forwards: Option<Box<FxHashMap<InternedPath, ForwardParents>>>,
  /// Paired outgoing file-symlink targets discovered inside this directory:
  /// symlink path -> canonical external target file.
  outgoing_file_forwards: Option<Box<FxHashMap<InternedPath, InternedPath>>>,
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

  pub(crate) fn has_forward_parent(&self, parent: &InternedPath) -> bool {
    self.forward_parents.contains(parent)
  }

  pub(crate) fn has_non_lexical_forward_parent(&self, dir_path: &InternedPath) -> bool {
    if self.forward_parents.is_empty() {
      return false;
    }
    let lexical_owner = DirectoryWatcher::owner(dir_path);
    let mut found = false;
    self.forward_parents.for_each(|parent| {
      if lexical_owner.as_ref() != Some(parent) {
        found = true;
      }
    });
    found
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

  pub(crate) fn outgoing_forward_single(&self) -> Option<&InternedPath> {
    self
      .outgoing_forwards
      .as_deref()
      .and_then(|set| (set.len() == 1).then(|| set.iter().next()).flatten())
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

  pub(crate) fn has_entry_forwards(&self) -> bool {
    self
      .entry_forwards
      .as_deref()
      .is_some_and(|map| !map.is_empty())
  }

  pub(crate) fn has_entry_forward(&self, target: &InternedPath) -> bool {
    self
      .entry_forwards
      .as_deref()
      .is_some_and(|map| map.contains_key(target))
  }

  pub(crate) fn add_entry_forward(&mut self, target: InternedPath, parent: InternedPath) -> bool {
    self
      .entry_forwards
      .get_or_insert_with(|| Box::new(FxHashMap::default()))
      .entry(target)
      .or_default()
      .insert(parent)
  }

  pub(crate) fn remove_entry_forward(
    &mut self,
    target: &InternedPath,
    parent: &InternedPath,
  ) -> bool {
    let Some(map) = self.entry_forwards.as_mut() else {
      return false;
    };
    let Some(parents) = map.get_mut(target) else {
      return false;
    };
    let removed = parents.remove(parent);
    if parents.is_empty() {
      map.remove(target);
    }
    if map.is_empty() {
      self.entry_forwards = None;
    }
    removed
  }

  pub(crate) fn for_each_entry_forward(
    &self,
    target: &InternedPath,
    mut f: impl FnMut(&InternedPath),
  ) {
    if let Some(parents) = self.entry_forwards.as_deref().and_then(|m| m.get(target)) {
      parents.for_each(|parent| f(parent));
    }
  }

  pub(crate) fn for_each_entry_forward_pair(
    &self,
    mut f: impl FnMut(&InternedPath, &InternedPath),
  ) {
    if let Some(map) = self.entry_forwards.as_deref() {
      for (target, parents) in map.iter() {
        parents.for_each(|parent| f(target, parent));
      }
    }
  }

  pub(crate) fn has_outgoing_file_forward(&self, link: &InternedPath) -> bool {
    self
      .outgoing_file_forwards
      .as_deref()
      .is_some_and(|map| map.contains_key(link))
  }

  /// Records `link -> target` and returns an old target that is no longer
  /// referenced by any symlink in this directory and must be detached.
  pub(crate) fn set_outgoing_file_forward(
    &mut self,
    link: InternedPath,
    target: InternedPath,
  ) -> Option<InternedPath> {
    let map = self
      .outgoing_file_forwards
      .get_or_insert_with(|| Box::new(FxHashMap::default()));
    if map.get(&link) == Some(&target) {
      return None;
    }
    let old = map.insert(link, target)?;
    (!map.values().any(|existing| existing == &old)).then_some(old)
  }

  /// Removes `link` and returns its former target if no other symlink in this
  /// directory still references that target.
  pub(crate) fn remove_outgoing_file_forward(
    &mut self,
    link: &InternedPath,
  ) -> Option<InternedPath> {
    let map = self.outgoing_file_forwards.as_mut()?;
    let old = map.remove(link)?;
    let still_referenced = map.values().any(|existing| existing == &old);
    if map.is_empty() {
      self.outgoing_file_forwards = None;
    }
    (!still_referenced).then_some(old)
  }

  /// Removes all outgoing file-symlink entries and returns deduplicated target
  /// file paths whose `entry_forwards` edge from this directory must be detached.
  pub(crate) fn take_outgoing_file_forwards(&mut self) -> Vec<InternedPath> {
    let Some(map) = self.outgoing_file_forwards.take() else {
      return Vec::new();
    };
    let mut targets = InternedPathSet::default();
    targets.extend(map.into_values());
    targets.into_iter().collect()
  }
}
