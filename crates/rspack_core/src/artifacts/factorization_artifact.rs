use std::sync::LazyLock;

use rspack_error::Diagnostic;
use rspack_paths::{InternedPathList, InternedPathSet};
use rustc_hash::FxHashMap;

use crate::DependencyId;

// Empty dependency sets are common (especially context and missing paths).
// Keep them out of the shared path-list interner on the worker hot path.
static EMPTY_PATHS: LazyLock<InternedPathList> = LazyLock::new(|| InternedPathList::new(&[]));

fn intern_paths(paths: InternedPathSet) -> Option<InternedPathList> {
  (!paths.is_empty()).then(|| paths.into_iter().collect())
}

#[derive(Debug, Clone)]
pub struct FactorizeInfo {
  related_dep_ids: Box<[DependencyId]>,
  file_dependencies: Option<InternedPathList>,
  context_dependencies: Option<InternedPathList>,
  missing_dependencies: Option<InternedPathList>,
  diagnostics: Box<[Diagnostic]>,
}

impl FactorizeInfo {
  pub fn new(
    diagnostics: Vec<Diagnostic>,
    related_dep_ids: Vec<DependencyId>,
    file_dependencies: InternedPathSet,
    context_dependencies: InternedPathSet,
    missing_dependencies: InternedPathSet,
  ) -> Self {
    assert!(
      !related_dep_ids.is_empty(),
      "factorization should contain at least one dependency"
    );
    Self {
      related_dep_ids: related_dep_ids.into_boxed_slice(),
      file_dependencies: intern_paths(file_dependencies),
      context_dependencies: intern_paths(context_dependencies),
      missing_dependencies: intern_paths(missing_dependencies),
      diagnostics: diagnostics.into_boxed_slice(),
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
    self.file_dependencies.as_ref().unwrap_or(&EMPTY_PATHS)
  }

  pub fn context_dependencies(&self) -> &InternedPathList {
    self.context_dependencies.as_ref().unwrap_or(&EMPTY_PATHS)
  }

  pub fn missing_dependencies(&self) -> &InternedPathList {
    self.missing_dependencies.as_ref().unwrap_or(&EMPTY_PATHS)
  }

  pub fn diagnostics(&self) -> &[Diagnostic] {
    &self.diagnostics
  }
}

#[derive(Debug, Default)]
pub(crate) struct FactorizationArtifact {
  infos: FxHashMap<DependencyId, FactorizeInfo>,
  // Only additional dependencies in a group need a reverse lookup.
  aliases: FxHashMap<DependencyId, DependencyId>,
}

impl FactorizationArtifact {
  pub(crate) fn insert(&mut self, info: FactorizeInfo) {
    let owner_dep_id = info.owner_dep_id();

    // The caller revokes any previous group before inserting its replacement.
    for &dep_id in &info.related_dep_ids()[1..] {
      let previous = self.aliases.insert(dep_id, owner_dep_id);
      debug_assert!(previous.is_none(), "dependency already assigned to a group");
    }
    let previous = self.infos.insert(owner_dep_id, info);
    debug_assert!(previous.is_none(), "factorization already recorded");
  }

  fn owner(&self, dep_id: &DependencyId) -> DependencyId {
    self.aliases.get(dep_id).copied().unwrap_or(*dep_id)
  }

  pub(crate) fn get(&self, dep_id: &DependencyId) -> Option<&FactorizeInfo> {
    self.infos.get(&self.owner(dep_id))
  }

  pub(crate) fn revoke(&mut self, dep_id: &DependencyId) -> Option<(DependencyId, FactorizeInfo)> {
    let owner_dep_id = self.owner(dep_id);
    let info = self.infos.remove(&owner_dep_id)?;
    for dep_id in &info.related_dep_ids()[1..] {
      self.aliases.remove(dep_id);
    }
    Some((owner_dep_id, info))
  }
}
