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

#[derive(Default)]
struct FileSymlinkForwards {
  /// Incoming file-level `Forward` edges (sorted by target file path):
  /// canonical target file in this directory -> upstream context directories.
  entry_forwards: Vec<(InternedPath, ForwardParents)>,
  /// Paired outgoing file-symlink targets discovered inside this directory
  /// (sorted by link path): symlink path -> canonical external target file.
  outgoing_file_forwards: Vec<(InternedPath, InternedPath)>,
}

impl FileSymlinkForwards {
  fn is_empty(&self) -> bool {
    self.entry_forwards.is_empty() && self.outgoing_file_forwards.is_empty()
  }
}

/// Per-directory subscription routes co-located with [`crate::directory_watcher::DirectorySnapshot`]
/// inside a single `DashMap` shard entry (`DirectoryWatcher`).
///
/// Owns:
/// - `External` subscriptions: explicit directory subscribers (`dir_subscribers`)
///   and direct child entry subscribers (`entry_subscribers`).
/// - `Forward` edges: incoming parent directories (`forward_parents`) that
///   propagate changes upward, paired non-lexical outgoing targets
///   (`outgoing_forwards`), canonical symlink alias target (`canonical_alias`),
///   and lazily-allocated file-symlink forward tables (`file_symlinks`).
#[derive(Default)]
pub(crate) struct DirRoutes {
  dir_subscribers: DirectorySubscribers,
  entry_subscribers: EntrySubscriberTable,
  forward_parents: ForwardParents,
  outgoing_forwards: Option<Box<InternedPathSet>>,
  /// Canonical target directory when this slot is a followed directory symlink
  /// (e.g. `ctx/linked` -> `/outside/real`). Enables sibling alias fan-out when
  /// OS events arrive on one symlink alias (e.g. Linux inotify shared inodes).
  canonical_alias: Option<InternedPath>,
  file_symlinks: Option<Box<FileSymlinkForwards>>,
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

  #[inline(never)]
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

  pub(crate) fn canonical_alias(&self) -> Option<&InternedPath> {
    self.canonical_alias.as_ref()
  }

  pub(crate) fn set_canonical_alias(&mut self, target: InternedPath) -> Option<InternedPath> {
    if self.canonical_alias.as_ref() == Some(&target) {
      return None;
    }
    self.canonical_alias.replace(target)
  }

  #[cfg_attr(not(feature = "testing"), allow(dead_code))]
  pub(crate) fn add_outgoing_forward(&mut self, target: InternedPath) -> bool {
    self
      .outgoing_forwards
      .get_or_insert_with(|| Box::new(InternedPathSet::default()))
      .insert(target)
  }

  #[cfg_attr(not(feature = "testing"), allow(dead_code))]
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
    let mut out = self
      .outgoing_forwards
      .take()
      .map_or_else(Vec::new, |set| set.into_iter().collect());
    if let Some(alias) = self.canonical_alias.take() {
      out.push(alias);
    }
    out
  }

  pub(crate) fn has_entry_forwards(&self) -> bool {
    self
      .file_symlinks
      .as_deref()
      .is_some_and(|fs| !fs.entry_forwards.is_empty())
  }

  #[inline(never)]
  pub(crate) fn has_entry_forward(&self, target: &InternedPath) -> bool {
    self.file_symlinks.as_deref().is_some_and(|fs| {
      fs.entry_forwards
        .binary_search_by(|(k, _)| k.cmp(target))
        .is_ok()
    })
  }

  #[inline(never)]
  pub(crate) fn add_entry_forward(&mut self, target: InternedPath, parent: InternedPath) -> bool {
    let list = &mut self
      .file_symlinks
      .get_or_insert_with(|| Box::new(FileSymlinkForwards::default()))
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
    let Some(fs) = self.file_symlinks.as_mut() else {
      return false;
    };
    let Ok(idx) = fs.entry_forwards.binary_search_by(|(k, _)| k.cmp(target)) else {
      return false;
    };
    let removed = fs.entry_forwards[idx].1.remove(parent);
    if fs.entry_forwards[idx].1.is_empty() {
      fs.entry_forwards.remove(idx);
    }
    if fs.is_empty() {
      self.file_symlinks = None;
    }
    removed
  }

  pub(crate) fn for_each_entry_forward(
    &self,
    target: &InternedPath,
    mut f: impl FnMut(&InternedPath),
  ) {
    if let Some(fs) = self.file_symlinks.as_deref()
      && let Ok(idx) = fs.entry_forwards.binary_search_by(|(k, _)| k.cmp(target))
    {
      fs.entry_forwards[idx].1.for_each(|parent| f(parent));
    }
  }

  pub(crate) fn for_each_entry_forward_pair(
    &self,
    mut f: impl FnMut(&InternedPath, &InternedPath),
  ) {
    if let Some(fs) = self.file_symlinks.as_deref() {
      for (target, parents) in fs.entry_forwards.iter() {
        parents.for_each(|parent| f(target, parent));
      }
    }
  }

  pub(crate) fn has_outgoing_file_forward(&self, link: &InternedPath) -> bool {
    self.file_symlinks.as_deref().is_some_and(|fs| {
      fs.outgoing_file_forwards
        .binary_search_by(|(k, _)| k.cmp(link))
        .is_ok()
    })
  }

  /// Records `link -> target` and returns an old target that is no longer
  /// referenced by any symlink in this directory and must be detached.
  #[inline(never)]
  pub(crate) fn set_outgoing_file_forward(
    &mut self,
    link: InternedPath,
    target: InternedPath,
  ) -> Option<InternedPath> {
    let list = &mut self
      .file_symlinks
      .get_or_insert_with(|| Box::new(FileSymlinkForwards::default()))
      .outgoing_file_forwards;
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

  /// Removes `link` and returns its former target if no other symlink in this
  /// directory still references that target.
  #[inline(never)]
  pub(crate) fn remove_outgoing_file_forward(
    &mut self,
    link: &InternedPath,
  ) -> Option<InternedPath> {
    let fs = self.file_symlinks.as_mut()?;
    let Ok(idx) = fs
      .outgoing_file_forwards
      .binary_search_by(|(k, _)| k.cmp(link))
    else {
      return None;
    };
    let (_, old) = fs.outgoing_file_forwards.remove(idx);
    let still_referenced = fs
      .outgoing_file_forwards
      .iter()
      .any(|(_, existing)| existing == &old);
    if fs.is_empty() {
      self.file_symlinks = None;
    }
    (!still_referenced).then_some(old)
  }

  /// Removes all outgoing file-symlink entries and returns deduplicated target
  /// file paths whose `entry_forwards` edge from this directory must be detached.
  #[inline(never)]
  pub(crate) fn take_outgoing_file_forwards(&mut self) -> Vec<InternedPath> {
    let Some(fs) = self.file_symlinks.as_mut() else {
      return Vec::new();
    };
    let list = std::mem::take(&mut fs.outgoing_file_forwards);
    if fs.is_empty() {
      self.file_symlinks = None;
    }
    let mut out = Vec::with_capacity(list.len());
    for (_, target) in list {
      if !out.contains(&target) {
        out.push(target);
      }
    }
    out
  }
}
