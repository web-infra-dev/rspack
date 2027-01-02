use std::hash::BuildHasherDefault;

use hashbrown::{HashMap, hash_map::EntryRef};
use rspack_collections::{IdentifierSet, SsoHashSet};
use rspack_paths::{InternedPath, InternedPathList};
use rustc_hash::{FxBuildHasher, FxHashSet};
use smallvec::SmallVec;
use ustr::IdentityHasher;

use crate::{DependencyId, ModuleIdentifier, utils::incremental_info::IncrementalInfo};

/// Tracks the modules and the dependency lists that currently reference a path.
#[derive(Debug, Default)]
struct PathResourceIds {
  modules: PathModules,
  groups: GroupRefs,
}

// Most paths belong to just one module. Promote on a second distinct
// module and keep the set for subsequent watch updates.
#[derive(Debug)]
enum PathModules {
  One(Option<ModuleIdentifier>),
  Many(IdentifierSet),
}

impl Default for PathModules {
  fn default() -> Self {
    Self::One(None)
  }
}

impl PathModules {
  fn insert(&mut self, module: ModuleIdentifier) {
    match self {
      Self::One(slot @ None) => *slot = Some(module),
      Self::One(Some(prev)) => {
        if *prev != module {
          let mut modules = IdentifierSet::default();
          modules.insert(*prev);
          modules.insert(module);
          *self = Self::Many(modules);
        }
      }
      Self::Many(modules) => {
        modules.insert(module);
      }
    }
  }

  fn remove(&mut self, module: &ModuleIdentifier) -> bool {
    match self {
      Self::One(slot) => slot.take_if(|id| id == module).is_some(),
      Self::Many(modules) => modules.remove(module),
    }
  }

  fn is_empty(&self) -> bool {
    match self {
      Self::One(slot) => slot.is_none(),
      Self::Many(modules) => modules.is_empty(),
    }
  }

  fn iter(&self) -> impl ExactSizeIterator<Item = &ModuleIdentifier> {
    match self {
      Self::One(slot) => either::Either::Left(slot.iter()),
      Self::Many(modules) => either::Either::Right(modules.iter()),
    }
  }
}

/// The dependency lists that mention one path.
#[derive(Debug)]
enum GroupRefs {
  Small(SmallVec<[InternedPathList; 2]>),
  /// Paths that belong to very many distinct lists - resolver candidates are
  /// probed from many different factorize results - switch to a set: removing
  /// a reference from a dense vector scans every entry, so dissolving one of
  /// those lists would cost one full scan per path it mentions and degrade
  /// into quadratic work, while a set removes in constant time.
  Hot(Box<FxHashSet<InternedPathList>>),
}

impl Default for GroupRefs {
  fn default() -> Self {
    Self::Small(SmallVec::new())
  }
}

impl GroupRefs {
  /// Above this many lists sharing a path, removing must not scan.
  const HOT_THRESHOLD: usize = 16;

  fn push(&mut self, list: InternedPathList) {
    match self {
      GroupRefs::Small(lists) => {
        if lists.len() < Self::HOT_THRESHOLD {
          lists.push(list);
        } else {
          let lists = std::mem::take(lists);
          *self = GroupRefs::Hot(Box::new(lists.into_iter().chain([list]).collect()));
        }
      }
      GroupRefs::Hot(lists) => {
        lists.insert(list);
      }
    }
  }

  fn remove(&mut self, list: &InternedPathList) {
    match self {
      GroupRefs::Small(lists) => lists.retain(|item| item != list),
      GroupRefs::Hot(lists) => {
        lists.remove(list);
      }
    }
  }

  fn is_empty(&self) -> bool {
    match self {
      GroupRefs::Small(lists) => lists.is_empty(),
      GroupRefs::Hot(lists) => lists.is_empty(),
    }
  }

  fn iter(&self) -> GroupRefsIter<'_> {
    match self {
      GroupRefs::Small(lists) => GroupRefsIter::Small(lists.iter()),
      GroupRefs::Hot(lists) => GroupRefsIter::Hot(lists.iter()),
    }
  }
}

/// Borrowed iteration over a path's group references.
#[derive(Debug)]
enum GroupRefsIter<'a> {
  Small(std::slice::Iter<'a, InternedPathList>),
  Hot(std::collections::hash_set::Iter<'a, InternedPathList>),
}

impl<'a> Iterator for GroupRefsIter<'a> {
  type Item = &'a InternedPathList;

  #[inline]
  fn next(&mut self) -> Option<Self::Item> {
    match self {
      GroupRefsIter::Small(lists) => lists.next(),
      GroupRefsIter::Hot(lists) => lists.next(),
    }
  }
}

impl PathResourceIds {
  fn is_empty(&self) -> bool {
    self.groups.is_empty() && self.modules.is_empty()
  }
}

/// The dependencies recorded with one exact interned path list.
type DependencyGroups = HashMap<InternedPathList, SsoHashSet<DependencyId>, FxBuildHasher>;

/// The resources that reference one path.
pub struct RelatedResourceIds<'a> {
  entry: &'a PathResourceIds,
  groups: &'a DependencyGroups,
}

impl<'a> RelatedResourceIds<'a> {
  /// The modules that built with this path.
  pub fn modules(&self) -> impl ExactSizeIterator<Item = &ModuleIdentifier> {
    self.entry.modules.iter()
  }

  /// Iterates the dependency ids whose factorize result lists this path.
  ///
  /// A dependency id is yielded once per list it was recorded with. Callers
  /// keep adding and removing a dependency balanced, so normally every id
  /// appears exactly once.
  pub fn dependencies(&self) -> DependencyIdsIter<'a> {
    DependencyIdsIter {
      refs: self.entry.groups.iter(),
      groups: self.groups,
      current: None,
    }
  }
}

/// Iterator over the dependency ids recorded for one path, across the lists
/// that mention it.
#[derive(Debug)]
pub struct DependencyIdsIter<'a> {
  refs: GroupRefsIter<'a>,
  groups: &'a DependencyGroups,
  current: Option<<&'a SsoHashSet<DependencyId> as IntoIterator>::IntoIter>,
}

impl Iterator for DependencyIdsIter<'_> {
  type Item = DependencyId;

  #[inline]
  fn next(&mut self) -> Option<Self::Item> {
    loop {
      if let Some(ids) = self.current.as_mut() {
        if let Some(id) = ids.next() {
          return Some(*id);
        }
        self.current = None;
      }
      let list = self.refs.next()?;
      self.current = self.groups.get(list).map(|ids| ids.iter());
    }
  }
}

/// Used to count file usage and track which modules/dependencies use each file
#[derive(Debug, Default)]
pub struct FileCounter {
  inner: HashMap<InternedPath, PathResourceIds, BuildHasherDefault<IdentityHasher>>,
  /// The dependency ids grouped by the interned list that recorded them.
  ///
  /// A dependency registers its file list at every path it mentions, but the
  /// ids themselves only belong to the list. Keying them by the interned list
  /// (equal lists share one handle) stores equal content once instead of once
  /// per referenced path, and adding or removing a dependency touches a single
  /// set no matter how many paths its list mentions.
  groups: DependencyGroups,
  incremental_info: IncrementalInfo<InternedPath, BuildHasherDefault<IdentityHasher>>,
}

impl FileCounter {
  /// Adds the files a module built with.
  pub fn add_module_files<'a>(
    &mut self,
    module: ModuleIdentifier,
    paths: impl IntoIterator<Item = &'a InternedPath>,
  ) {
    for path in paths {
      let entry = self.inner.entry_ref(path).or_insert_with(|| {
        self.incremental_info.mark_as_add(path);
        PathResourceIds::default()
      });
      entry.modules.insert(module);
    }
  }

  /// Removes the files a module built with.
  pub fn remove_module_files<'a>(
    &mut self,
    module: ModuleIdentifier,
    paths: impl IntoIterator<Item = &'a InternedPath>,
  ) {
    for path in paths {
      let Some(entry) = self.inner.get_mut(path) else {
        panic!("unable to remove untracked file {path}");
      };
      if !entry.modules.remove(&module) {
        panic!("unable to remove path '{path}' with module '{module}', it has not been added.",)
      }
      if entry.is_empty() {
        self.incremental_info.mark_as_remove(path);
        self.inner.remove(path);
      }
    }
  }

  /// Adds the interned file list that a dependency factorized with.
  pub fn add_dependency_files(&mut self, dependency: DependencyId, list: &InternedPathList) {
    if list.is_empty() {
      return;
    }
    match self.groups.entry_ref(list) {
      EntryRef::Occupied(mut group) => {
        group.get_mut().insert(dependency);
      }
      EntryRef::Vacant(group) => {
        for path in list.as_slice() {
          let entry = self.inner.entry_ref(path).or_insert_with(|| {
            self.incremental_info.mark_as_add(path);
            PathResourceIds::default()
          });
          entry.groups.push(list.clone());
        }
        group.insert(std::iter::once(dependency).collect());
      }
    }
  }

  /// Removes the interned file list that a dependency factorized with.
  pub fn remove_dependency_files(&mut self, dependency: DependencyId, list: &InternedPathList) {
    if list.is_empty() {
      return;
    }
    let Some(group) = self.groups.get_mut(list) else {
      panic!("unable to remove dependency {dependency:?}, its list is not tracked.");
    };
    if !group.remove(&dependency) {
      panic!("unable to remove dependency {dependency:?}, it has not been added.");
    }
    if group.is_empty() {
      self.groups.remove(list);
      for path in list.as_slice() {
        let entry = self
          .inner
          .get_mut(path)
          .expect("a path of a tracked list should be tracked");
        entry.groups.remove(list);
        if entry.is_empty() {
          self.incremental_info.mark_as_remove(path);
          self.inner.remove(path);
        }
      }
    }
  }

  /// Get the file that has been used
  pub fn files(&self) -> impl Iterator<Item = &InternedPath> {
    self.inner.keys()
  }

  /// Get the resource ids (modules/dependencies) that use a specific file
  pub fn related_resource_ids(&self, path: &InternedPath) -> Option<RelatedResourceIds<'_>> {
    self.inner.get(path).map(|entry| RelatedResourceIds {
      entry,
      groups: &self.groups,
    })
  }

  /// reset incremental info
  pub fn reset_incremental_info(&mut self) {
    self.incremental_info.reset();
  }

  /// Added files compared to the `files()` when call reset_incremental_info
  pub fn added_files(&self) -> impl Iterator<Item = &InternedPath> {
    self.incremental_info.added().iter()
  }

  /// Updated files compared to the `files()` when call reset_incremental_info
  pub fn updated_files(&self) -> impl Iterator<Item = &InternedPath> {
    self.incremental_info.updated().iter()
  }

  /// Removed files compared to the `files()` when call reset_incremental_info
  pub fn removed_files(&self) -> impl Iterator<Item = &InternedPath> {
    self.incremental_info.removed().iter()
  }
}

#[cfg(test)]
mod test {
  use rspack_paths::{InternedPath, InternedPathList, InternedPathSet};

  use super::FileCounter;
  use crate::{DependencyId, ModuleIdentifier};

  #[test]
  fn file_counter_is_available() {
    let mut counter = FileCounter::default();
    let file_a = InternedPath::from("/a");
    let file_b = InternedPath::from("/b");
    let file_list_a = {
      let mut list = InternedPathSet::default();
      list.insert(file_a.clone());
      list
    };
    let file_list_b = {
      let mut list = InternedPathSet::default();
      list.insert(file_b.clone());
      list
    };
    let file_list_all = {
      let mut list = InternedPathSet::default();
      list.insert(file_a);
      list.insert(file_b);
      list
    };

    let module_1: ModuleIdentifier = "A".into();
    let module_2: ModuleIdentifier = "B".into();

    counter.add_module_files(module_1, &file_list_all);
    counter.add_module_files(module_2, &file_list_a);
    assert_eq!(counter.files().count(), 2);
    assert_eq!(counter.added_files().count(), 2);
    assert_eq!(counter.removed_files().count(), 0);

    // test repeated additions
    counter.add_module_files(module_1, &file_list_all);
    assert_eq!(counter.files().count(), 2);
    assert_eq!(counter.added_files().count(), 2);
    assert_eq!(counter.removed_files().count(), 0);

    counter.remove_module_files(module_1, &file_list_a);
    assert_eq!(counter.files().count(), 2);
    assert_eq!(counter.added_files().count(), 2);
    assert_eq!(counter.removed_files().count(), 0);

    counter.remove_module_files(module_1, &file_list_b);
    assert_eq!(counter.files().count(), 1);
    assert_eq!(counter.added_files().count(), 1);
    assert_eq!(counter.removed_files().count(), 0);

    counter.remove_module_files(module_2, &file_list_a);
    assert_eq!(counter.files().count(), 0);
    assert_eq!(counter.added_files().count(), 0);
    assert_eq!(counter.removed_files().count(), 0);
  }

  #[test]
  #[should_panic]
  fn file_counter_remove_file_with_panic() {
    let mut counter = FileCounter::default();
    let file_a = InternedPath::from("/a");
    let file_list_a = {
      let mut list = InternedPathSet::default();
      list.insert(file_a);
      list
    };
    let module: ModuleIdentifier = "A".into();
    counter.remove_module_files(module, &file_list_a);
  }

  #[test]
  fn file_counter_reset_incremental_info() {
    let mut counter = FileCounter::default();
    let file_a = InternedPath::from("/a");
    let file_list_a = {
      let mut list = InternedPathSet::default();
      list.insert(file_a);
      list
    };
    let module_1: ModuleIdentifier = "A".into();
    let module_2: ModuleIdentifier = "B".into();

    counter.add_module_files(module_1, &file_list_a);
    assert_eq!(counter.added_files().count(), 1);
    assert_eq!(counter.removed_files().count(), 0);

    counter.reset_incremental_info();
    assert_eq!(counter.added_files().count(), 0);
    assert_eq!(counter.removed_files().count(), 0);

    counter.remove_module_files(module_1, &file_list_a);
    assert_eq!(counter.added_files().count(), 0);
    assert_eq!(counter.removed_files().count(), 1);

    counter.add_module_files(module_1, &file_list_a);
    assert_eq!(counter.added_files().count(), 0);
    assert_eq!(counter.removed_files().count(), 0);

    counter.reset_incremental_info();
    assert_eq!(counter.added_files().count(), 0);
    assert_eq!(counter.removed_files().count(), 0);

    counter.add_module_files(module_2, &file_list_a);
    assert_eq!(counter.added_files().count(), 0);
    assert_eq!(counter.removed_files().count(), 0);

    counter.remove_module_files(module_1, &file_list_a);
    assert_eq!(counter.added_files().count(), 0);
    assert_eq!(counter.removed_files().count(), 0);

    counter.remove_module_files(module_2, &file_list_a);
    assert_eq!(counter.added_files().count(), 0);
    assert_eq!(counter.removed_files().count(), 1);
  }

  #[test]
  fn file_counter_tracks_modules_and_dependencies_separately() {
    let mut counter = FileCounter::default();
    let file = InternedPath::from("/a");
    let dependency_list = InternedPathList::from_vec(vec![file.clone()]);
    let module: ModuleIdentifier = "A".into();
    let dependency = DependencyId::from(1);

    counter.add_module_files(module, [&file]);
    counter.add_dependency_files(dependency, &dependency_list);

    let ids = counter
      .related_resource_ids(&file)
      .expect("should track path resource ids");
    assert_eq!(ids.modules().len(), 1);
    assert_eq!(ids.dependencies().count(), 1);

    counter.remove_module_files(module, [&file]);
    let ids = counter
      .related_resource_ids(&file)
      .expect("should keep dependency after removing module");
    assert_eq!(ids.modules().len(), 0);
    assert_eq!(ids.dependencies().count(), 1);
  }
}
