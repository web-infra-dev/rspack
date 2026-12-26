use rspack_hash::RspackHasher;

use crate::{
  DependencyCondition, DependencyId, ExportsInfoArtifact, ModuleGraph, ModuleGraphCacheArtifact,
  ModuleIdentifier, RuntimeSpec, SideEffectsStateArtifact,
};

/// A copyable connection identity allocated by its owning module graph.
/// Multiple connections may share a dependency while retaining distinct IDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ModuleGraphConnectionId(u32);

impl From<u32> for ModuleGraphConnectionId {
  fn from(id: u32) -> Self {
    Self(id)
  }
}

impl std::ops::Deref for ModuleGraphConnectionId {
  type Target = u32;

  fn deref(&self) -> &Self::Target {
    &self.0
  }
}

/// Connections are cloned when concatenation copies an inner module's external
/// references to a new root, preserving the dependency while changing the origin.
#[derive(Debug, Clone, Eq)]
pub struct ModuleGraphConnection {
  pub id: ModuleGraphConnectionId,
  pub dependency_id: DependencyId,
  /// The referencing module identifier
  pub original_module_identifier: Option<ModuleIdentifier>,
  pub resolved_original_module_identifier: Option<ModuleIdentifier>,
  pub resolved_module: ModuleIdentifier,

  /// The referenced module identifier
  module_identifier: ModuleIdentifier,

  active: bool,
  pub conditional: bool,
}

impl std::hash::Hash for ModuleGraphConnection {
  fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
    self.id.hash(state);
  }
}

impl PartialEq for ModuleGraphConnection {
  fn eq(&self, other: &Self) -> bool {
    self.id == other.id
  }
}

impl ModuleGraphConnection {
  pub fn new(
    id: ModuleGraphConnectionId,
    dependency_id: DependencyId,
    original_module_identifier: Option<ModuleIdentifier>,
    module_identifier: ModuleIdentifier,
    conditional: bool,
  ) -> Self {
    Self {
      id,
      dependency_id,
      original_module_identifier,
      module_identifier,
      active: true,
      conditional,
      resolved_original_module_identifier: original_module_identifier,
      resolved_module: module_identifier,
    }
  }

  pub fn force_inactive(&mut self) {
    self.active = false;
    self.conditional = false;
  }

  #[inline]
  pub fn is_active(
    &self,
    module_graph: &ModuleGraph,
    runtime: Option<&RuntimeSpec>,
    module_graph_cache: &ModuleGraphCacheArtifact,
    side_effects_state_artifact: &SideEffectsStateArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
  ) -> bool {
    if !self.conditional {
      return self.active;
    }
    module_graph
      .get_condition_state(
        self,
        runtime,
        module_graph_cache,
        side_effects_state_artifact,
        exports_info_artifact,
      )
      .is_not_false()
  }

  #[inline]
  pub fn is_target_active(
    &self,
    module_graph: &ModuleGraph,
    runtime: Option<&RuntimeSpec>,
    module_graph_cache: &ModuleGraphCacheArtifact,
    side_effects_state_artifact: &SideEffectsStateArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
  ) -> bool {
    if !self.conditional {
      return self.active;
    }
    module_graph.is_connection_active(
      self,
      runtime,
      module_graph_cache,
      side_effects_state_artifact,
      exports_info_artifact,
    )
  }

  pub fn active_state(
    &self,
    module_graph: &ModuleGraph,
    runtime: Option<&RuntimeSpec>,
    module_graph_cache: &ModuleGraphCacheArtifact,
    side_effects_state_artifact: &SideEffectsStateArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
  ) -> ConnectionState {
    self.active_state_with(
      module_graph,
      runtime,
      module_graph_cache,
      side_effects_state_artifact,
      exports_info_artifact,
      |_, _| None,
    )
  }

  /// Let a scan specialize a known condition. On a miss, evaluate the same
  /// condition normally without looking it up again.
  #[inline]
  pub fn active_state_with(
    &self,
    module_graph: &ModuleGraph,
    runtime: Option<&RuntimeSpec>,
    module_graph_cache: &ModuleGraphCacheArtifact,
    side_effects_state_artifact: &SideEffectsStateArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
    specialize: impl FnOnce(&Self, &DependencyCondition) -> Option<ConnectionState>,
  ) -> ConnectionState {
    if !self.conditional {
      return ConnectionState::Active(self.active);
    }

    let condition = module_graph.dependency_condition(&self.dependency_id);
    specialize(self, condition).unwrap_or_else(|| {
      condition.get_connection_state(
        self,
        runtime,
        module_graph,
        module_graph_cache,
        side_effects_state_artifact,
        exports_info_artifact,
      )
    })
  }

  #[inline]
  pub fn module_identifier(&self) -> &ModuleIdentifier {
    &self.module_identifier
  }

  /// used for set module identifier after clone the [ModuleGraphConnection]
  #[inline]
  pub fn set_module_identifier(&mut self, mi: ModuleIdentifier) {
    self.module_identifier = mi;
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConnectionState {
  Active(bool),
  // While determining the active state, this flag is used to signal a circular connection.
  CircularConnection,
  // Module itself is not connected, but transitive modules are connected transitively.
  TransitiveOnly,
}

impl rspack_hash::RspackHash for ConnectionState {
  fn hash(&self, state: &mut RspackHasher) {
    match self {
      ConnectionState::Active(value) => {
        "active".hash(state);
        value.hash(state);
      }
      ConnectionState::CircularConnection => "circular".hash(state),
      ConnectionState::TransitiveOnly => "transitive-only".hash(state),
    }
  }
}

impl ConnectionState {
  pub fn is_true(&self) -> bool {
    matches!(self, ConnectionState::Active(true))
  }

  pub fn is_not_false(&self) -> bool {
    !matches!(self, ConnectionState::Active(false))
  }

  pub fn is_false(&self) -> bool {
    !self.is_not_false()
  }
}

impl std::ops::Add for ConnectionState {
  type Output = Self;
  fn add(self, other: Self) -> Self::Output {
    if matches!(self, ConnectionState::Active(true))
      || matches!(other, ConnectionState::Active(true))
    {
      return ConnectionState::Active(true);
    }
    if matches!(self, ConnectionState::Active(false)) {
      return other;
    }
    if matches!(other, ConnectionState::Active(false)) {
      return self;
    }
    if matches!(self, ConnectionState::TransitiveOnly) {
      return other;
    }
    if matches!(other, ConnectionState::TransitiveOnly) {
      return self;
    }
    self
  }
}
