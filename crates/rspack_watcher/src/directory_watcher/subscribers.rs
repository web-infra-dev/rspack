use std::{borrow::Borrow, collections::hash_map::Entry};

use rspack_paths::{InternedPath, InternedPathSet};
use smallvec::SmallVec;

use crate::paths::{LogicalPath, LogicalPathMap, TargetPath, TargetPathMap, TargetRef};

/// Subscription kind for a direct child entry inside a `DirectoryWatcher`.
/// Explicit directory subscriptions live in [`DirectorySubscribers`] instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WatcherSubKind {
  File,
  Missing,
  DirectoryHop,
}

impl WatcherSubKind {
  pub(crate) fn is_file_level(self) -> bool {
    matches!(self, Self::File | Self::DirectoryHop)
  }
}

pub(crate) struct Subscriptions<K>(SmallVec<[(K, u64); 1]>);

impl<K> Default for Subscriptions<K> {
  fn default() -> Self {
    Self(SmallVec::new())
  }
}

impl<K: Eq + Clone> Subscriptions<K> {
  pub(crate) fn is_empty(&self) -> bool {
    self.0.is_empty()
  }

  pub(crate) fn add(&mut self, key: &K, start_time: u64) {
    if let Some((_, time)) = self.0.iter_mut().find(|(existing, _)| existing == key) {
      *time = start_time;
    } else {
      self.0.push((key.clone(), start_time));
    }
  }

  pub(crate) fn remove(&mut self, key: &K) {
    self.0.retain(|(existing, _)| existing != key);
  }
}

/// Explicit directory subscriptions on the watcher's own path.
pub(crate) type DirectorySubscribers = Subscriptions<LogicalPath>;

impl DirectorySubscribers {
  pub(crate) fn logical_paths(&self) -> Vec<LogicalPath> {
    self.0.iter().map(|(path, _)| path.clone()).collect()
  }

  pub(crate) fn min_start_time(&self) -> Option<u64> {
    self.0.iter().map(|(_, time)| *time).min()
  }

  pub(crate) fn has_unmasked(
    &self,
    finished_at: u64,
    parent_missing_logicals: &InternedPathSet,
  ) -> bool {
    self.0.iter().any(|(path, time)| {
      *time <= finished_at && !parent_missing_logicals.contains(&path.normalized_dir())
    })
  }
}

type KindSubscriptions = Subscriptions<WatcherSubKind>;

impl KindSubscriptions {
  fn has(&self, kind: WatcherSubKind) -> bool {
    self.0.iter().any(|(k, _)| *k == kind)
  }

  fn has_file(&self) -> bool {
    self.0.iter().any(|(kind, _)| kind.is_file_level())
  }

  fn has_missing(&self) -> bool {
    self.has(WatcherSubKind::Missing)
  }

  fn has_unmasked_file(&self) -> bool {
    self.has_file() && !self.has_missing()
  }
}

/// A symlink hop can have many aliases. Index them by path so attaching or
/// detaching a batch of aliases does not scan the entire batch for each path.
#[derive(Default)]
pub(crate) struct EntrySubscribers {
  direct: KindSubscriptions,
  aliases: Option<Box<LogicalPathMap<KindSubscriptions>>>,
}

impl EntrySubscribers {
  fn insert(
    &mut self,
    target: TargetRef<'_>,
    kind: WatcherSubKind,
    path: &LogicalPath,
    start_time: u64,
  ) {
    let subs = if target.as_interned() == path.as_interned() {
      &mut self.direct
    } else {
      self
        .aliases
        .get_or_insert_default()
        .entry(path.clone())
        .or_default()
    };
    subs.add(&kind, start_time);
  }

  fn remove(&mut self, target: TargetRef<'_>, kind: WatcherSubKind, path: &LogicalPath) -> bool {
    if target.as_interned() == path.as_interned() {
      self.direct.remove(&kind);
    } else if let Some(aliases) = &mut self.aliases
      && let Entry::Occupied(mut slot) = aliases.entry(path.clone())
    {
      slot.get_mut().remove(&kind);
      if slot.get().is_empty() {
        slot.remove();
      }
      if aliases.is_empty() {
        self.aliases = None;
      }
    }
    self.direct.is_empty() && self.aliases.is_none()
  }

  fn aliases(&self) -> impl Iterator<Item = (&LogicalPath, &KindSubscriptions)> {
    self.aliases.as_deref().into_iter().flatten()
  }

  fn subscriptions(&self) -> impl Iterator<Item = &KindSubscriptions> {
    std::iter::once(&self.direct).chain(self.aliases().map(|(_, subs)| subs))
  }

  fn paths_matching<'a>(
    &'a self,
    target: &'a InternedPath,
    matches: impl Fn(&KindSubscriptions) -> bool + 'a,
  ) -> impl Iterator<Item = LogicalPath> + 'a {
    let direct =
      (!self.direct.is_empty() && matches(&self.direct)).then(|| LogicalPath::new(target.clone()));
    direct.into_iter().chain(
      self
        .aliases()
        .filter(move |(_, subs)| matches(subs))
        .map(|(path, _)| path.clone()),
    )
  }

  pub(crate) fn has_file(&self) -> bool {
    self.subscriptions().any(KindSubscriptions::has_file)
  }

  pub(crate) fn has_missing(&self) -> bool {
    self.subscriptions().any(KindSubscriptions::has_missing)
  }

  fn min_start_time(&self, include_missing: bool) -> Option<u64> {
    self
      .subscriptions()
      .flat_map(|subs| &subs.0)
      .filter(|(kind, _)| include_missing || kind.is_file_level())
      .map(|(_, time)| *time)
      .min()
  }
}

/// Direct-child-entry reverse subscriber table owned by a single `DirectoryWatcher`.
/// Keyed by physical [`TargetPath`] (never `self.path`, which lives in [`DirectorySubscribers`]).
#[derive(Default)]
pub(crate) struct EntrySubscriberTable {
  entries: TargetPathMap<EntrySubscribers>,
}

impl EntrySubscriberTable {
  pub(crate) fn aliased_files(&self) -> impl Iterator<Item = &InternedPath> {
    self
      .entries
      .iter()
      .filter(|(_, subs)| subs.aliases().any(|(_, sub)| sub.has(WatcherSubKind::File)))
      .map(|(target, _)| target.as_interned())
  }

  pub(crate) fn is_empty(&self) -> bool {
    self.entries.is_empty()
  }

  pub(crate) fn contains(&self, target: &(impl Borrow<InternedPath> + ?Sized)) -> bool {
    self.entries.contains_key(target.borrow())
  }

  pub(crate) fn iter(&self) -> impl Iterator<Item = (&TargetPath, &EntrySubscribers)> {
    self.entries.iter()
  }

  pub(crate) fn keys(&self) -> impl Iterator<Item = &TargetPath> {
    self.entries.keys()
  }

  pub(crate) fn watched_target_paths(&self) -> InternedPathSet {
    self
      .entries
      .keys()
      .map(|target| target.as_interned().clone())
      .collect()
  }

  pub(crate) fn add(
    &mut self,
    target: TargetRef<'_>,
    kind: WatcherSubKind,
    logical_path: &LogicalPath,
    start_time: u64,
  ) {
    self.entries.entry(target.to_owned()).or_default().insert(
      target,
      kind,
      logical_path,
      start_time,
    );
  }

  pub(crate) fn remove(
    &mut self,
    target: TargetRef<'_>,
    kind: WatcherSubKind,
    logical_path: &LogicalPath,
  ) {
    if let Entry::Occupied(mut slot) = self.entries.entry(target.to_owned())
      && slot.get_mut().remove(target, kind, logical_path)
    {
      slot.remove();
    }
  }

  pub(crate) fn has_file(&self, target: &(impl Borrow<InternedPath> + ?Sized)) -> bool {
    self
      .entries
      .get(target.borrow())
      .is_some_and(EntrySubscribers::has_file)
  }

  pub(crate) fn has_explicit_file(&self, target: &InternedPath) -> bool {
    self.entries.get(target).is_some_and(|subs| {
      subs
        .subscriptions()
        .any(|sub| sub.has(WatcherSubKind::File))
    })
  }

  pub(crate) fn file_logical_paths(&self, target: &InternedPath) -> Vec<LogicalPath> {
    self.entries.get(target).map_or_else(Vec::new, |subs| {
      subs
        .paths_matching(target, |sub| sub.has(WatcherSubKind::File))
        .collect()
    })
  }

  pub(crate) fn all_file_logical_paths(&self) -> impl Iterator<Item = LogicalPath> + '_ {
    self.entries.iter().flat_map(|(target, subs)| {
      subs.paths_matching(target.as_interned(), |sub| sub.has(WatcherSubKind::File))
    })
  }

  pub(crate) fn has_missing(&self, target: &(impl Borrow<InternedPath> + ?Sized)) -> bool {
    self
      .entries
      .get(target.borrow())
      .is_some_and(EntrySubscribers::has_missing)
  }

  pub(crate) fn has_file_or_missing(&self, target: &(impl Borrow<InternedPath> + ?Sized)) -> bool {
    self.contains(target)
  }

  pub(crate) fn has_missing_for_logical(
    &self,
    target: TargetRef<'_>,
    logical_path: &LogicalPath,
  ) -> bool {
    self.entries.get(target.as_interned()).is_some_and(|subs| {
      if target.as_interned() == logical_path.as_interned() {
        subs.direct.has_missing()
      } else {
        subs
          .aliases
          .as_deref()
          .and_then(|aliases| aliases.get(logical_path))
          .is_some_and(KindSubscriptions::has_missing)
      }
    })
  }

  pub(crate) fn missing_logical_paths(
    &self,
    target: &(impl Borrow<InternedPath> + ?Sized),
  ) -> InternedPathSet {
    self
      .entries
      .get(target.borrow())
      .into_iter()
      .flat_map(|subs| subs.paths_matching(target.borrow(), KindSubscriptions::has_missing))
      .map(|path| path.normalized_dir())
      .collect()
  }

  pub(crate) fn has_missing_for_normalized_logical(
    &self,
    target: TargetRef<'_>,
    logical_path: &LogicalPath,
  ) -> bool {
    let norm_logical = logical_path.normalized_dir();
    self.entries.get(target.as_interned()).is_some_and(|subs| {
      subs
        .paths_matching(target.as_interned(), KindSubscriptions::has_missing)
        .any(|path| path.normalized_dir() == norm_logical)
    })
  }

  pub(crate) fn file_or_missing_logical_paths(
    &self,
    target: &(impl Borrow<InternedPath> + ?Sized),
    include_file: bool,
    include_missing: bool,
  ) -> Vec<LogicalPath> {
    self
      .entries
      .get(target.borrow())
      .map_or_else(Vec::new, |subs| {
        subs
          .paths_matching(target.borrow(), |sub| {
            (include_file && sub.has_file()) || (include_missing && sub.has_missing())
          })
          .collect()
      })
  }

  pub(crate) fn initial_missing_logical_paths(
    &self,
    target: &(impl Borrow<InternedPath> + ?Sized),
  ) -> Vec<LogicalPath> {
    self
      .entries
      .get(target.borrow())
      .map_or_else(Vec::new, |subs| {
        subs
          .paths_matching(target.borrow(), KindSubscriptions::has_unmasked_file)
          .collect()
      })
  }

  pub(crate) fn has_unmasked_file(&self, target: &(impl Borrow<InternedPath> + ?Sized)) -> bool {
    self.entries.get(target.borrow()).is_some_and(|subs| {
      subs
        .subscriptions()
        .any(KindSubscriptions::has_unmasked_file)
    })
  }

  pub(crate) fn min_target_start_time(
    &self,
    target: &(impl Borrow<InternedPath> + ?Sized),
  ) -> Option<u64> {
    self
      .entries
      .get(target.borrow())
      .and_then(|subs| subs.min_start_time(true))
  }

  pub(crate) fn min_file_start_time(
    &self,
    target: &(impl Borrow<InternedPath> + ?Sized),
  ) -> Option<u64> {
    self
      .entries
      .get(target.borrow())
      .and_then(|subs| subs.min_start_time(false))
  }

  /// Returns all direct child targets with file-level subscriptions and their
  /// logical paths, used when the owning directory itself is removed/moved so
  /// coalesced removal events (macOS FSEvents, Linux `rename`) still report
  /// removed files (matching Watchpack's `onDirectoryRemoved`).
  pub(crate) fn collect_file_subscribers(&self) -> Vec<(InternedPath, Vec<LogicalPath>)> {
    self
      .entries
      .iter()
      .filter(|(_, subs)| subs.has_file())
      .map(|(target, subs)| {
        (
          target.as_interned().clone(),
          subs
            .paths_matching(target.as_interned(), |_| true)
            .collect(),
        )
      })
      .collect()
  }
}
