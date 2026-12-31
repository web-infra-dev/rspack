use std::collections::hash_map::Entry;

use rspack_error::Diagnostic;
use rspack_paths::{InternedPathList, InternedPathSet};
use rustc_hash::FxHashMap;

use crate::{DependencyId, DependencyIdList};

#[derive(Debug, Clone)]
pub struct FactorizeInfo {
  related_dep_ids: DependencyIdList,
  pub(crate) paths: FactorizePaths,
  diagnostics: Vec<Diagnostic>,
}

/// Only the three reference-counted path lists are shared across importers.
#[derive(Debug, Clone)]
pub(crate) struct FactorizePaths {
  file_dependencies: InternedPathList,
  context_dependencies: InternedPathList,
  missing_dependencies: InternedPathList,
}

impl FactorizePaths {
  pub(crate) fn for_dependencies(self, related_dep_ids: DependencyIdList) -> FactorizeInfo {
    FactorizeInfo {
      related_dep_ids,
      paths: self,
      diagnostics: Vec::new(),
    }
  }
}

impl FactorizeInfo {
  pub fn new(
    diagnostics: Vec<Diagnostic>,
    related_dep_ids: DependencyIdList,
    file_dependencies: InternedPathSet,
    context_dependencies: InternedPathSet,
    missing_dependencies: InternedPathSet,
  ) -> Self {
    assert!(
      !related_dep_ids.is_empty(),
      "factorization should contain at least one dependency"
    );
    let collect = |paths: InternedPathSet| {
      let mut items = Vec::with_capacity(paths.len());
      items.extend(paths);
      InternedPathList::from_vec(items)
    };
    Self {
      related_dep_ids,
      paths: FactorizePaths {
        file_dependencies: collect(file_dependencies),
        context_dependencies: collect(context_dependencies),
        missing_dependencies: collect(missing_dependencies),
      },
      diagnostics,
    }
  }

  pub fn owner_dep_id(&self) -> DependencyId {
    self.related_dep_ids[0]
  }

  pub fn is_success(&self) -> bool {
    self.diagnostics.is_empty()
  }

  pub fn related_dep_ids(&self) -> &[DependencyId] {
    &self.related_dep_ids
  }

  pub fn file_dependencies(&self) -> &InternedPathList {
    &self.paths.file_dependencies
  }

  pub fn context_dependencies(&self) -> &InternedPathList {
    &self.paths.context_dependencies
  }

  pub fn missing_dependencies(&self) -> &InternedPathList {
    &self.paths.missing_dependencies
  }

  pub fn diagnostics(&self) -> &[Diagnostic] {
    &self.diagnostics
  }
}

#[derive(Debug, Default)]
pub(crate) struct FactorizationArtifact {
  infos: FxHashMap<DependencyId, FactorizeInfo>,
  // The first dependency owns the record. Only its siblings need a reverse lookup.
  dependency_owners: FxHashMap<DependencyId, DependencyId>,
}

impl FactorizationArtifact {
  pub(crate) fn insert(&mut self, info: FactorizeInfo) {
    let owner_dep_id = info.owner_dep_id();
    let entry = self.infos.entry(owner_dep_id);
    debug_assert!(
      matches!(entry, Entry::Vacant(_)),
      "record_factorization should revoke the previous factorization before inserting"
    );

    for dep_id in &info.related_dep_ids()[1..] {
      let previous_owner = self.dependency_owners.insert(*dep_id, owner_dep_id);
      debug_assert!(
        previous_owner.is_none() || previous_owner == Some(owner_dep_id),
        "dependency should only belong to one factorization"
      );
    }
    entry.insert_entry(info);
  }

  pub(crate) fn get(&self, dep_id: &DependencyId) -> Option<&FactorizeInfo> {
    let owner_dep_id = self.dependency_owners.get(dep_id).unwrap_or(dep_id);
    self.infos.get(owner_dep_id)
  }

  pub(crate) fn revoke(&mut self, dep_id: &DependencyId) -> Option<(DependencyId, FactorizeInfo)> {
    let owner_dep_id = *self.dependency_owners.get(dep_id).unwrap_or(dep_id);
    let info = self.infos.remove(&owner_dep_id)?;
    for related_dep_id in &info.related_dep_ids()[1..] {
      self.dependency_owners.remove(related_dep_id);
    }
    Some((owner_dep_id, info))
  }
}
