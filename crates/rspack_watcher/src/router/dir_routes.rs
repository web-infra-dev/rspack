use rspack_paths::{InternedPath, InternedPathSet};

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

  #[cfg(feature = "testing")]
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

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum OutgoingSymlinkTarget {
  File(InternedPath),
  Dir(InternedPath),
}

#[derive(Default)]
struct SymlinkForwards {
  /// Incoming file-level `Forward` edges (sorted by target file path):
  /// canonical target file in this directory -> upstream context directories.
  entry_forwards: Vec<(InternedPath, ForwardParents)>,
  /// Paired outgoing symlink targets discovered inside this directory
  /// (sorted by link path): symlink path -> canonical external file or dir target.
  outgoing_symlinks: Vec<(InternedPath, OutgoingSymlinkTarget)>,
}

impl SymlinkForwards {
  fn is_empty(&self) -> bool {
    self.entry_forwards.is_empty() && self.outgoing_symlinks.is_empty()
  }
}

/// Per-directory subscription routes co-located with [`crate::directory_watcher::DirectorySnapshot`]
/// inside a single `DashMap` shard entry (`DirectoryWatcher`).
///
/// Owns:
/// - `External` subscriptions: explicit directory subscribers (`dir_subscribers`)
///   and direct child entry subscribers (`entry_subscribers`).
/// - `Forward` edges: incoming parent directories (`forward_parents`) that
///   propagate changes upward, and lazily-allocated symlink forward tables
///   (`symlinks`).
#[derive(Default)]
pub(crate) struct DirRoutes {
  dir_subscribers: DirectorySubscribers,
  entry_subscribers: EntrySubscriberTable,
  forward_parents: ForwardParents,
  symlinks: Option<Box<SymlinkForwards>>,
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

  pub(crate) fn for_each_non_lexical_forward_parent(
    &self,
    dir_path: &InternedPath,
    mut f: impl FnMut(&InternedPath),
  ) {
    if self.forward_parents.is_empty() {
      return;
    }
    let lexical_owner = DirectoryWatcher::owner(dir_path);
    self.forward_parents.for_each(|parent| {
      if lexical_owner.as_ref() != Some(parent) {
        f(parent);
      }
    });
  }

  #[inline(never)]
  pub(crate) fn has_non_lexical_forward_parent(&self, dir_path: &InternedPath) -> bool {
    let mut found = false;
    self.for_each_non_lexical_forward_parent(dir_path, |_| {
      found = true;
    });
    found
  }

  #[cfg(feature = "testing")]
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

  /// Removes all outgoing symlink entries and returns deduplicated
  /// `(dir_targets, file_targets)` whose downstream edges must be detached.
  #[inline(never)]
  pub(crate) fn take_outgoing_symlinks(&mut self) -> (Vec<InternedPath>, Vec<InternedPath>) {
    let Some(symlinks) = self.symlinks.as_mut() else {
      return (Vec::new(), Vec::new());
    };
    let entries = std::mem::take(&mut symlinks.outgoing_symlinks);
    if symlinks.is_empty() {
      self.symlinks = None;
    }
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for (_, target) in entries {
      match target {
        OutgoingSymlinkTarget::Dir(dir) => {
          if !dirs.contains(&dir) {
            dirs.push(dir);
          }
        }
        OutgoingSymlinkTarget::File(file) => {
          if !files.contains(&file) {
            files.push(file);
          }
        }
      }
    }
    (dirs, files)
  }

  pub(crate) fn has_entry_forwards(&self) -> bool {
    self
      .symlinks
      .as_deref()
      .is_some_and(|s| !s.entry_forwards.is_empty())
  }

  #[inline(never)]
  pub(crate) fn has_entry_forward(&self, target: &InternedPath) -> bool {
    self.symlinks.as_deref().is_some_and(|s| {
      s.entry_forwards
        .binary_search_by(|(k, _)| k.cmp(target))
        .is_ok()
    })
  }

  #[inline(never)]
  pub(crate) fn add_entry_forward(&mut self, target: InternedPath, parent: InternedPath) -> bool {
    let list = &mut self
      .symlinks
      .get_or_insert_with(|| Box::new(SymlinkForwards::default()))
      .entry_forwards;
    match list.binary_search_by(|(k, _)| k.cmp(&target)) {
      Ok(idx) => list[idx].1.insert(parent),
      Err(idx) => {
        let mut parents = ForwardParents::Empty;
        parents.insert(parent);
        list.insert(idx, (target, parents));
        true
      }
    }
  }

  #[inline(never)]
  pub(crate) fn remove_entry_forward(
    &mut self,
    target: &InternedPath,
    parent: &InternedPath,
  ) -> bool {
    let Some(s) = self.symlinks.as_mut() else {
      return false;
    };
    let Ok(idx) = s.entry_forwards.binary_search_by(|(k, _)| k.cmp(target)) else {
      return false;
    };
    let removed = s.entry_forwards[idx].1.remove(parent);
    if s.entry_forwards[idx].1.is_empty() {
      s.entry_forwards.remove(idx);
    }
    if s.is_empty() {
      self.symlinks = None;
    }
    removed
  }

  pub(crate) fn for_each_entry_forward(
    &self,
    target: &InternedPath,
    mut f: impl FnMut(&InternedPath),
  ) {
    if let Some(s) = self.symlinks.as_deref()
      && let Ok(idx) = s.entry_forwards.binary_search_by(|(k, _)| k.cmp(target))
    {
      s.entry_forwards[idx].1.for_each(|parent| f(parent));
    }
  }

  pub(crate) fn for_each_entry_forward_pair(
    &self,
    mut f: impl FnMut(&InternedPath, &InternedPath),
  ) {
    if let Some(s) = self.symlinks.as_deref() {
      for (target, parents) in s.entry_forwards.iter() {
        parents.for_each(|parent| f(target, parent));
      }
    }
  }

  pub(crate) fn has_outgoing_symlink(&self, link: &InternedPath) -> bool {
    self
      .symlinks
      .as_deref()
      .is_some_and(|s| has_link_mapping(&s.outgoing_symlinks, link))
  }

  pub(crate) fn has_outgoing_symlink_to(&self, target: &OutgoingSymlinkTarget) -> bool {
    self.symlinks.as_deref().is_some_and(|s| {
      s.outgoing_symlinks
        .iter()
        .any(|(_, existing)| existing == target)
    })
  }

  /// Records `link -> target` and returns a former target (of either kind) that
  /// is no longer referenced by any symlink in this directory and must be detached.
  #[inline(never)]
  pub(crate) fn set_outgoing_symlink(
    &mut self,
    link: InternedPath,
    target: OutgoingSymlinkTarget,
  ) -> Option<OutgoingSymlinkTarget> {
    let list = &mut self
      .symlinks
      .get_or_insert_with(|| Box::new(SymlinkForwards::default()))
      .outgoing_symlinks;
    set_link_mapping(list, link, target)
  }

  /// Removes `link` and returns its former target if no other symlink in this
  /// directory still references that target.
  #[inline(never)]
  pub(crate) fn remove_outgoing_symlink(
    &mut self,
    link: &InternedPath,
  ) -> Option<OutgoingSymlinkTarget> {
    let s = self.symlinks.as_mut()?;
    let removed = remove_link_mapping(&mut s.outgoing_symlinks, link);
    if s.is_empty() {
      self.symlinks = None;
    }
    removed
  }

  /// Removes all outgoing directory-symlink entries pointing to `target_dir`
  /// (used when `target_dir` itself is deleted on disk).
  #[inline(never)]
  pub(crate) fn remove_outgoing_dir_forwards_to_target(&mut self, target_dir: &InternedPath) {
    let Some(s) = self.symlinks.as_mut() else {
      return;
    };
    s.outgoing_symlinks.retain(|(_, existing)| match existing {
      OutgoingSymlinkTarget::Dir(dir) => dir != target_dir,
      OutgoingSymlinkTarget::File(_) => true,
    });
    if s.is_empty() {
      self.symlinks = None;
    }
  }
}

fn has_link_mapping<V>(list: &[(InternedPath, V)], link: &InternedPath) -> bool {
  list.binary_search_by(|(k, _)| k.cmp(link)).is_ok()
}

fn set_link_mapping<V: PartialEq>(
  list: &mut Vec<(InternedPath, V)>,
  link: InternedPath,
  target: V,
) -> Option<V> {
  match list.binary_search_by(|(k, _)| k.cmp(&link)) {
    Ok(idx) => {
      if list[idx].1 == target {
        return None;
      }
      let old = std::mem::replace(&mut list[idx].1, target);
      (!list.iter().any(|(_, existing)| existing == &old)).then_some(old)
    }
    Err(idx) => {
      list.insert(idx, (link, target));
      None
    }
  }
}

fn remove_link_mapping<V: PartialEq>(
  list: &mut Vec<(InternedPath, V)>,
  link: &InternedPath,
) -> Option<V> {
  let idx = list.binary_search_by(|(k, _)| k.cmp(link)).ok()?;
  let (_, old) = list.remove(idx);
  let still_referenced = list.iter().any(|(_, existing)| existing == &old);
  (!still_referenced).then_some(old)
}
