use std::{collections::hash_map::Entry, hash::BuildHasherDefault};

use rspack_collections::{IdentifierHasher, IdentifierMap, IdentifierSet};
use rspack_error::Diagnostic;
use rustc_hash::FxHashSet;

use crate::{
  ArtifactExt, BuildDependency, DependencyId, FactorizationArtifact, FactorizeInfo, ModuleGraph,
  ModuleIdentifier, NormalModule, SideEffectsStateArtifact,
  compilation::build_module_graph::{ModuleToLazyMake, module_build_cache::ModuleBuildCache},
  incremental::IncrementalPasses,
  incremental_info::IncrementalInfo,
  utils::FileCounter,
};

/// Make Artifact, including all side effects of the make stage.
#[derive(Debug)]
pub struct BuildModuleGraphArtifact {
  // temporary data, used by subsequent steps of BuildModuleGraph, should be reset when rebuild.
  /// BuildModuleGraph stage affected modules.
  ///
  /// Added and updated modules are present in the module graph.
  pub affected_modules: IncrementalInfo<ModuleIdentifier, BuildHasherDefault<IdentifierHasher>>,
  /// Modules built in this compilation.
  ///
  /// Unlike `affected_modules`, modules restored from the build cache are excluded.
  pub(crate) built_modules: IdentifierSet,
  /// Best alternative name per duplicate NormalModule, consumed at the end of make.
  user_request_candidates: IdentifierMap<Option<Box<str>>>,
  /// BuildModuleGraph stage affected dependencies.
  ///
  /// Dependency additions are tracked only when mutations are writable.
  /// Removals are always tracked.
  pub(crate) affected_dependencies: IncrementalInfo<DependencyId>,
  /// Main-graph cache session for the current build; never recovered or persisted.
  pub(crate) module_build_cache: Option<ModuleBuildCache>,

  // data
  /// Module graph data
  pub module_graph: ModuleGraph,
  /// Factorization results and invalidation metadata, grouped by dependency.
  pub(crate) factorization_artifact: FactorizationArtifact,
  pub side_effects_state_artifact: SideEffectsStateArtifact,
  pub module_to_lazy_make: ModuleToLazyMake,

  // statistical data, which can be regenerated from module_graph and factorization_artifact.
  /// Diagnostic non-empty modules in the module graph.
  pub make_failed_module: IdentifierSet,
  /// Factorize failed dependencies in module graph
  pub make_failed_dependencies: FxHashSet<DependencyId>,
  /// Entry dependencies in the module graph
  pub entry_dependencies: FxHashSet<DependencyId>,
  /// The files that current module graph depends on.
  pub file_dependencies: FileCounter,
  /// The directory that current module graph depends on.
  pub context_dependencies: FileCounter,
  /// The missing files that current module graph depends on.
  pub missing_dependencies: FileCounter,
  /// The files which cache depends on.
  pub build_dependencies: FileCounter,
}

impl BuildModuleGraphArtifact {
  #[allow(clippy::new_without_default)]
  pub fn new() -> Self {
    Self {
      affected_modules: Default::default(),
      built_modules: Default::default(),
      user_request_candidates: Default::default(),
      affected_dependencies: Default::default(),
      module_build_cache: None,
      module_graph: Default::default(),
      factorization_artifact: Default::default(),
      side_effects_state_artifact: Default::default(),
      module_to_lazy_make: Default::default(),
      make_failed_module: Default::default(),
      make_failed_dependencies: Default::default(),
      entry_dependencies: Default::default(),
      file_dependencies: Default::default(),
      context_dependencies: Default::default(),
      missing_dependencies: Default::default(),
      build_dependencies: Default::default(),
    }
  }

  pub fn get_module_graph(&self) -> &ModuleGraph {
    &self.module_graph
  }
  pub fn get_module_graph_mut(&mut self) -> &mut ModuleGraph {
    &mut self.module_graph
  }

  pub fn factorize_info(&self, dep_id: &DependencyId) -> Option<&FactorizeInfo> {
    self.factorization_artifact.get(dep_id)
  }

  pub(crate) fn record_factorization(&mut self, factorize_info: FactorizeInfo) {
    let owner_dep_id = factorize_info.owner_dep_id();
    self.revoke_factorization(&owner_dep_id);

    if !factorize_info.is_success() {
      self.make_failed_dependencies.insert(owner_dep_id);
    }

    self
      .file_dependencies
      .add_dependency_files(owner_dep_id, factorize_info.file_dependencies());
    self
      .context_dependencies
      .add_dependency_files(owner_dep_id, factorize_info.context_dependencies());
    self
      .missing_dependencies
      .add_dependency_files(owner_dep_id, factorize_info.missing_dependencies());

    self.factorization_artifact.insert(factorize_info);
  }

  fn revoke_factorization(&mut self, dep_id: &DependencyId) -> Option<FactorizeInfo> {
    let (owner_dep_id, factorize_info) = self.factorization_artifact.revoke(dep_id)?;
    self.make_failed_dependencies.remove(&owner_dep_id);

    self
      .file_dependencies
      .remove_dependency_files(owner_dep_id, factorize_info.file_dependencies());
    self
      .context_dependencies
      .remove_dependency_files(owner_dep_id, factorize_info.context_dependencies());
    self
      .missing_dependencies
      .remove_dependency_files(owner_dep_id, factorize_info.missing_dependencies());

    Some(factorize_info)
  }

  pub fn steal_side_effects_state_artifact(&mut self) -> SideEffectsStateArtifact {
    std::mem::take(&mut self.side_effects_state_artifact)
  }

  pub fn set_side_effects_state_artifact(
    &mut self,
    side_effects_state_artifact: SideEffectsStateArtifact,
  ) {
    self.side_effects_state_artifact = side_effects_state_artifact;
  }

  /// revoke a module and return multiple parent ModuleIdentifier and DependencyId pair that can generate it.
  ///
  /// This function will update index on MakeArtifact.
  pub fn revoke_module(&mut self, module_identifier: &ModuleIdentifier) -> Vec<BuildDependency> {
    let module = self
      .module_graph
      .module_by_identifier(module_identifier)
      .expect("should have module");
    // clean module build info
    let build_info = module.build_info();
    self
      .file_dependencies
      .remove_module_files(*module_identifier, &build_info.dependencies.file);
    self
      .context_dependencies
      .remove_module_files(*module_identifier, build_info.dependencies.context());
    self
      .missing_dependencies
      .remove_module_files(*module_identifier, build_info.dependencies.missing());
    self
      .build_dependencies
      .remove_module_files(*module_identifier, build_info.dependencies.build());
    self.make_failed_module.remove(module_identifier);

    // clean incoming & all_dependencies(outgoing) factorize info
    let mgm = self
      .module_graph
      .module_graph_module_by_identifier(module_identifier)
      .expect("should have mgm");
    let dep_ids = mgm
      .all_dependencies()
      .iter()
      .copied()
      .chain(
        self
          .module_graph
          .get_incoming_connections(module_identifier)
          .map(|con| con.dependency_id),
      )
      .collect::<Vec<_>>();
    for dep_id in dep_ids {
      self.make_failed_dependencies.remove(&dep_id);
      self.revoke_factorization(&dep_id);
      self.affected_dependencies.mark_as_remove(&dep_id);
    }

    self.affected_modules.mark_as_remove(module_identifier);
    self.user_request_candidates.remove(module_identifier);
    self.built_modules.remove(module_identifier);
    self.module_to_lazy_make.revoke_module(module_identifier);
    self.module_graph.revoke_module(module_identifier)
  }

  /// revoke a dependency and return parent ModuleIdentifier and itself pair.
  ///
  /// If `force` is true, the dependency will be completely removed, and nothing will be returned.
  /// This function will update index on MakeArtifact.
  pub fn revoke_dependency(&mut self, dep_id: &DependencyId, force: bool) -> Vec<BuildDependency> {
    self.make_failed_dependencies.remove(dep_id);

    let factorization = self.revoke_factorization(dep_id);
    let revoke_dep_ids = factorization
      .as_ref()
      .map_or(std::slice::from_ref(dep_id), FactorizeInfo::related_dep_ids);
    let mg = &mut self.module_graph;
    revoke_dep_ids
      .iter()
      .filter_map(|dep_id| {
        self.affected_dependencies.mark_as_remove(dep_id);
        mg.revoke_dependency(dep_id, force)
      })
      .collect()
  }

  pub fn diagnostics(&self) -> Vec<Diagnostic> {
    let mg = self.get_module_graph();
    let module_diagnostics = self
      .make_failed_module
      .iter()
      .flat_map(|module_identifier| {
        let m = mg
          .module_by_identifier(module_identifier)
          .expect("should have module");
        m.diagnostics()
          .iter()
          .cloned()
          .map(|mut d| {
            d.module_identifier = Some(*module_identifier);
            d
          })
          .collect::<Vec<_>>()
      });
    let dep_diagnostics = self.make_failed_dependencies.iter().flat_map(|dep_id| {
      let origin_module_identifier = mg.get_parent_module(dep_id);
      self
        .factorize_info(dep_id)
        .expect("should have factorize info")
        .diagnostics()
        .iter()
        .cloned()
        .map(|mut d| {
          d.module_identifier = origin_module_identifier.copied();
          d
        })
        .collect::<Vec<_>>()
    });
    module_diagnostics.chain(dep_diagnostics).collect()
  }

  /// A losing factory can publish its result before the build owner. Reduce
  /// these requests independently, then compare with the owner once after make.
  pub(crate) fn record_user_request(&mut self, id: ModuleIdentifier, candidate: Option<Box<str>>) {
    // None (the resource itself) sorts first, then compare resolved requests.
    match self.user_request_candidates.entry(id) {
      Entry::Vacant(entry) => {
        entry.insert(candidate);
      }
      Entry::Occupied(mut entry) if &candidate < entry.get() => {
        entry.insert(candidate);
      }
      _ => {}
    }
  }

  pub(crate) fn finalize_user_requests(&mut self, is_rebuild: bool) {
    for (id, candidate) in std::mem::take(&mut self.user_request_candidates) {
      // Never rename a module retained from a previous compilation.
      if (!is_rebuild || self.built_modules.contains(&id))
        && let Some(module) = self.module_graph.module_by_identifier(&id)
        && let Some(normal) = module.downcast_ref::<NormalModule>()
      {
        normal.finalize_user_request(candidate);
      }
    }
  }

  pub fn reset_temporary_data(&mut self) {
    self.affected_modules.reset();
    self.built_modules = Default::default();
    self.affected_dependencies.reset();
    self.side_effects_state_artifact = Default::default();

    self.file_dependencies.reset_incremental_info();
    self.context_dependencies.reset_incremental_info();
    self.missing_dependencies.reset_incremental_info();
    self.build_dependencies.reset_incremental_info();
  }

  pub fn built_modules(&self) -> &IdentifierSet {
    &self.built_modules
  }

  pub fn revoked_modules(&self) -> impl Iterator<Item = &ModuleIdentifier> {
    self.affected_modules.dirty()
  }
}

impl ArtifactExt for BuildModuleGraphArtifact {
  const PASS: IncrementalPasses = IncrementalPasses::BUILD_MODULE_GRAPH;
  fn recover(incremental: &crate::incremental::Incremental, new: &mut Self, old: &mut Self) {
    if incremental.mutations_readable(Self::PASS) {
      std::mem::swap(new, old);
      new.module_build_cache = None;
      new.user_request_candidates.clear();
      // Make hooks can read built modules before reset_temporary_data runs.
      new.affected_modules.reset();
      new.built_modules = Default::default();
      new.get_module_graph_mut().reset();
      new.side_effects_state_artifact = Default::default();
    }
  }
}
