use std::{cmp::Ordering, hash::BuildHasherDefault};

use rspack_collections::{IdentifierHasher, IdentifierSet};
use rspack_error::Diagnostic;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::{
  ArtifactExt, BuildDependency, DependencyId, FactorizationArtifact, FactorizeInfo, Module,
  ModuleGraph, ModuleIdentifier, NormalModule, SideEffectsStateArtifact,
  compilation::build_module_graph::{ModuleToLazyMake, module_build_cache::ModuleBuildCache},
  incremental::IncrementalPasses,
  incremental_info::IncrementalInfo,
  utils::FileCounter,
};

fn compare_normal_module_user_request(a: Option<&str>, b: Option<&str>) -> Ordering {
  match (a, b) {
    (None, None) => Ordering::Equal,
    // Plain resource requests (`user_request == resource`) always win over
    // inline-loader or matchResource requests.
    (None, Some(_)) => Ordering::Less,
    (Some(_), None) => Ordering::Greater,
    (Some(a), Some(b)) => {
      let a_bangs = a.bytes().filter(|&byte| byte == b'!').count();
      let b_bangs = b.bytes().filter(|&byte| byte == b'!').count();
      a_bangs.cmp(&b_bangs).then_with(|| a.cmp(b))
    }
  }
}

/// Tracks non-resource `NormalModule.user_request` overrides across factorizations
/// so modules with multiple incoming requests deterministically resolve to the same
/// canonical `user_request` regardless of concurrency order or incremental rebuilds.
#[derive(Debug, Default)]
pub(crate) struct NormalModuleUserRequests {
  /// Non-resource `user_request` overrides keyed by factorization `owner_dep_id`.
  overrides_by_owner: FxHashMap<DependencyId, Box<str>>,
  /// Factorizations whose resolved module was not a `NormalModule` (e.g. `SelfModule`),
  /// keyed by factorization `owner_dep_id`, so they are ignored during reconciliation.
  non_normal_owners: FxHashSet<DependencyId>,
  /// `NormalModule` identifiers that currently have at least one incoming edge with
  /// a non-resource `user_request` override.
  modules_with_overrides: IdentifierSet,
  /// Modules in `modules_with_overrides` whose incoming edges were revoked and need
  /// reconciliation once graph repair finishes.
  dirty_modules: IdentifierSet,
  /// Modules whose `user_request` changed in-place during this build without being
  /// revoked, so incremental passes can refresh derived metadata without treating
  /// the module as revoked.
  updated_modules: IdentifierSet,
}

impl NormalModuleUserRequests {
  fn record_override(
    &mut self,
    owner_dep_id: DependencyId,
    module_identifier: ModuleIdentifier,
    user_request: Box<str>,
  ) -> bool {
    self.overrides_by_owner.insert(owner_dep_id, user_request);
    self.modules_with_overrides.insert(module_identifier)
  }

  fn record_non_normal(&mut self, owner_dep_id: DependencyId) {
    self.non_normal_owners.insert(owner_dep_id);
  }

  fn remove_owner(&mut self, owner_dep_id: &DependencyId) -> bool {
    self.non_normal_owners.remove(owner_dep_id);
    self.overrides_by_owner.remove(owner_dep_id).is_some()
  }

  fn remove_module(&mut self, module_identifier: &ModuleIdentifier) {
    self.modules_with_overrides.remove(module_identifier);
    self.dirty_modules.remove(module_identifier);
    self.updated_modules.remove(module_identifier);
  }

  fn mark_dirty_if_tracked(&mut self, module_identifier: &ModuleIdentifier) {
    if self.modules_with_overrides.contains(module_identifier) {
      self.dirty_modules.insert(*module_identifier);
    }
  }

  fn compute_canonical(
    &self,
    module_graph: &ModuleGraph,
    factorization_artifact: &FactorizationArtifact,
    module_identifier: &ModuleIdentifier,
  ) -> Option<(Option<Box<str>>, bool)> {
    let mut best: Option<Option<&str>> = None;
    let mut has_override = false;

    for connection in module_graph.get_incoming_connections(module_identifier) {
      let owner_dep_id = factorization_artifact.owner_dep_id(&connection.dependency_id);
      if self.non_normal_owners.contains(owner_dep_id) {
        continue;
      }
      let candidate = self.overrides_by_owner.get(owner_dep_id).map(Box::as_ref);
      if candidate.is_some() {
        has_override = true;
      }
      best = Some(match best {
        None => candidate,
        Some(current) => {
          if compare_normal_module_user_request(candidate, current).is_lt() {
            candidate
          } else {
            current
          }
        }
      });
    }

    best.map(|canonical| (canonical.map(Box::from), has_override))
  }
}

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
  /// Canonical `NormalModule.user_request` tracking across concurrent factorizations.
  pub(crate) normal_module_user_requests: NormalModuleUserRequests,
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
      affected_dependencies: Default::default(),
      module_build_cache: None,
      module_graph: Default::default(),
      factorization_artifact: Default::default(),
      normal_module_user_requests: Default::default(),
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

  pub(crate) fn record_normal_module_user_request(
    &mut self,
    owner_dep_id: DependencyId,
    module_identifier: ModuleIdentifier,
    user_request: Option<Box<str>>,
  ) -> bool {
    match user_request {
      Some(user_request) => self.normal_module_user_requests.record_override(
        owner_dep_id,
        module_identifier,
        user_request,
      ),
      None => false,
    }
  }

  pub(crate) fn record_non_normal_factorization(&mut self, owner_dep_id: DependencyId) {
    self
      .normal_module_user_requests
      .record_non_normal(owner_dep_id);
  }

  pub(crate) fn has_normal_module_user_request_override(
    &self,
    module_identifier: &ModuleIdentifier,
  ) -> bool {
    self
      .normal_module_user_requests
      .modules_with_overrides
      .contains(module_identifier)
  }

  pub(crate) fn user_request_updated_modules(&self) -> &IdentifierSet {
    &self.normal_module_user_requests.updated_modules
  }

  pub(crate) fn reconcile_built_normal_module(&mut self, module: &dyn Module) {
    let module_identifier = module.identifier();
    if !self
      .normal_module_user_requests
      .modules_with_overrides
      .contains(&module_identifier)
    {
      return;
    }
    let Some(normal_module) = module.downcast_ref::<NormalModule>() else {
      return;
    };
    if !normal_module.has_user_request_override() {
      return;
    }
    let Some((canonical, _)) = self.normal_module_user_requests.compute_canonical(
      &self.module_graph,
      &self.factorization_artifact,
      &module_identifier,
    ) else {
      return;
    };
    normal_module.update_user_request_override_if_smaller(
      canonical.as_deref(),
      compare_normal_module_user_request,
    );
  }

  pub(crate) fn reconcile_normal_module_on_add(
    &mut self,
    module_identifier: &ModuleIdentifier,
    owner_dep_id: &DependencyId,
    is_override: bool,
    first_override_for_module: bool,
  ) {
    if !is_override {
      if !self
        .normal_module_user_requests
        .modules_with_overrides
        .contains(module_identifier)
      {
        return;
      }
      let Some(normal_module) = self
        .module_graph
        .module_by_identifier(module_identifier)
        .and_then(|module| module.downcast_ref::<NormalModule>())
      else {
        return;
      };
      if normal_module
        .update_user_request_override_if_smaller(None, compare_normal_module_user_request)
      {
        self
          .normal_module_user_requests
          .updated_modules
          .insert(*module_identifier);
      }
      return;
    }

    let Some(candidate) = self
      .normal_module_user_requests
      .overrides_by_owner
      .get(owner_dep_id)
      .map(Box::as_ref)
    else {
      return;
    };
    let Some(normal_module) = self
      .module_graph
      .module_by_identifier(module_identifier)
      .and_then(|module| module.downcast_ref::<NormalModule>())
    else {
      return;
    };
    if normal_module
      .update_user_request_override_if_smaller(Some(candidate), compare_normal_module_user_request)
    {
      self
        .normal_module_user_requests
        .updated_modules
        .insert(*module_identifier);
    } else if first_override_for_module {
      // A previously plain-only module was not tracked when a plain incoming edge
      // was revoked earlier in this rebuild; rescan once after repair finishes.
      self
        .normal_module_user_requests
        .dirty_modules
        .insert(*module_identifier);
    }
  }

  pub(crate) fn reconcile_dirty_normal_module_user_requests(&mut self) {
    if self.normal_module_user_requests.dirty_modules.is_empty() {
      return;
    }
    let dirty_modules = std::mem::take(&mut self.normal_module_user_requests.dirty_modules);
    for module_identifier in dirty_modules {
      if !self
        .normal_module_user_requests
        .modules_with_overrides
        .contains(&module_identifier)
      {
        continue;
      }
      let Some(module) = self
        .module_graph
        .module_by_identifier(&module_identifier)
        .cloned()
      else {
        continue;
      };
      let Some(normal_module) = module.downcast_ref::<NormalModule>() else {
        continue;
      };
      let Some((canonical, has_override)) = self.normal_module_user_requests.compute_canonical(
        &self.module_graph,
        &self.factorization_artifact,
        &module_identifier,
      ) else {
        continue;
      };
      if !has_override {
        self
          .normal_module_user_requests
          .modules_with_overrides
          .remove(&module_identifier);
      }
      if normal_module.set_user_request_override(canonical) {
        self
          .normal_module_user_requests
          .updated_modules
          .insert(module_identifier);
      }
    }
  }

  fn revoke_factorization(&mut self, dep_id: &DependencyId) -> Option<FactorizeInfo> {
    let (owner_dep_id, factorize_info) = self.factorization_artifact.revoke(dep_id)?;
    if self.normal_module_user_requests.remove_owner(&owner_dep_id)
      && let Some(target) = self
        .module_graph
        .module_identifier_by_dependency_id(&owner_dep_id)
    {
      self
        .normal_module_user_requests
        .mark_dirty_if_tracked(target);
    }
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

    if !self
      .normal_module_user_requests
      .modules_with_overrides
      .is_empty()
    {
      for connection in self
        .module_graph
        .get_outgoing_connections(module_identifier)
      {
        let target = connection.module_identifier();
        if target != module_identifier {
          self
            .normal_module_user_requests
            .mark_dirty_if_tracked(target);
        }
      }
    }
    self
      .normal_module_user_requests
      .remove_module(module_identifier);

    self.affected_modules.mark_as_remove(module_identifier);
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
    let user_requests = &mut self.normal_module_user_requests;
    revoke_dep_ids
      .iter()
      .filter_map(|dep_id| {
        if !user_requests.modules_with_overrides.is_empty()
          && let Some(target) = mg.module_identifier_by_dependency_id(dep_id)
        {
          user_requests.mark_dirty_if_tracked(target);
        }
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

  pub fn reset_temporary_data(&mut self) {
    self.affected_modules.reset();
    self.built_modules = Default::default();
    self.affected_dependencies.reset();
    self.normal_module_user_requests.dirty_modules.clear();
    self.normal_module_user_requests.updated_modules.clear();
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
      // Make hooks can read built modules before reset_temporary_data runs.
      new.affected_modules.reset();
      new.built_modules = Default::default();
      new.normal_module_user_requests.dirty_modules.clear();
      new.normal_module_user_requests.updated_modules.clear();
      new.get_module_graph_mut().reset();
      new.side_effects_state_artifact = Default::default();
    }
  }
}
