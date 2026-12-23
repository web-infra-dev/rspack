pub mod internal;
pub mod rollback;

use std::{hash::BuildHasherDefault, num::NonZeroU32, sync::Arc};

use internal::try_get_module_graph_module_mut_by_identifier;
use rayon::prelude::*;
use rspack_collections::{IdentifierHasher, IdentifierMap};
use rspack_error::Result;
use rspack_intern::Atom;
use rustc_hash::{FxHashMap as HashMap, FxHashSet};

use crate::{
  AsyncDependenciesBlock, AsyncDependenciesBlockId, AsyncDependenciesBlockIdMap,
  AsyncDependenciesBlockIndex, AsyncDependenciesBlockRef, AsyncModulesArtifact, Compilation,
  DependenciesBlock, Dependency, ExportInfo, ImportedByDeferModulesArtifact,
  ModuleGraphCacheArtifact, RuntimeSpec, SideEffectsStateArtifact, UsedNameItem,
};
mod module;
pub use module::*;
mod connection;
pub use connection::*;

use crate::{
  BoxDependency, DependencyCondition, DependencyId, DependencyRef, ExportsInfoArtifact,
  ModuleIdentifier, ModuleRef,
};

// TODO Here request can be used Atom
pub type ImportVarMap = HashMap<(Option<ModuleIdentifier>, bool), String /* import_var */>;

pub type BuildDependency = (
  DependencyId,
  Option<ModuleIdentifier>, /* parent module */
);

/// https://github.com/webpack/webpack/blob/ac7e531436b0d47cd88451f497cdfd0dad41535d/lib/ModuleGraph.js#L742-L748
#[derive(Debug, Clone)]
pub struct DependencyExtraMeta {
  pub ids: Vec<Atom>,
  pub explanation: Option<&'static str>,
}

// Only redirected dependencies need metadata. Store one-based indices so empty
// slots cost four bytes and redirects of the same dependency reuse its entry.
#[derive(Debug, Default)]
struct DependencyMetaMap {
  indices: rollback::DenseDependencyIdMap<NonZeroU32>,
  values: Vec<DependencyExtraMeta>,
}

impl DependencyMetaMap {
  #[inline]
  fn index(&self, id: &DependencyId) -> Option<usize> {
    self.indices.get(id).map(|index| index.get() as usize - 1)
  }

  #[inline]
  fn get(&self, id: &DependencyId) -> Option<&DependencyExtraMeta> {
    self.values.get(self.index(id)?)
  }

  fn insert(&mut self, id: DependencyId, meta: DependencyExtraMeta) {
    if let Some(index) = self.index(&id) {
      self.values[index] = meta;
      return;
    }

    let index = u32::try_from(self.values.len() + 1)
      .ok()
      .and_then(NonZeroU32::new)
      .expect("too many dependency metadata entries");
    self.values.push(meta);
    self.indices.insert(id, index);
  }

  fn stats(&self) -> rollback::DenseStorageStats {
    let mut stats = self.indices.stats();
    stats.bytes += self.values.capacity() * size_of::<DependencyExtraMeta>();
    stats
  }
}

#[derive(Debug, Default, Clone)]
pub struct DependencyParents {
  pub block: Option<AsyncDependenciesBlockIndex>,
  pub module: ModuleIdentifier,
  pub index_in_block: u32,
}

#[derive(Debug, Default)]
pub struct IncomingConnectionsByOriginModule<'a> {
  modules: IdentifierMap<Vec<&'a ModuleGraphConnection>>,
}

impl<'a> IncomingConnectionsByOriginModule<'a> {
  fn with_capacity(capacity: usize) -> Self {
    Self {
      modules: IdentifierMap::with_capacity_and_hasher(capacity, Default::default()),
    }
  }

  fn push(
    &mut self,
    origin_module: Option<ModuleIdentifier>,
    connection: &'a ModuleGraphConnection,
  ) {
    if let Some(origin_module) = origin_module {
      self
        .modules
        .entry(origin_module)
        .or_default()
        .push(connection);
    }
  }

  pub fn modules(&self) -> &IdentifierMap<Vec<&'a ModuleGraphConnection>> {
    &self.modules
  }
}

/// Internal data structure for ModuleGraph
/// There're 3 kinds of data in module_graph here
/// 1. Data only setting during Make Phase which no need for clone or overlay to recover
/// 2. Data modified during Seal Phase which no need for clone or overlay to recover
/// 3. Data modified both during Seal Phase and Make Phase which need for clone or overlay to recover
///    3.1 only the contained modified in seal phase which can be reverted
///    3.2 the item is modified which can only use overlay or clone to recover
#[derive(Debug, Default)]
pub(crate) struct ModuleGraphData {
  /****** only modified during Make Phase */
  /// Module indexed by `ModuleIdentifier`.
  pub(crate) modules:
    rollback::RollbackMap<ModuleIdentifier, ModuleRef, BuildHasherDefault<IdentifierHasher>>,

  /// Dependencies indexed by `DependencyId`.
  dependencies: rollback::DenseDependencyIdMap<DependencyRef>,
  /// Current make-stage deferrals, kept with the graph across incremental rebuilds.
  lazy_dependencies: FxHashSet<DependencyId>,
  /// AsyncDependenciesBlocks indexed by `AsyncDependenciesBlockId`.
  blocks: AsyncDependenciesBlockIdMap<AsyncDependenciesBlockRef>,

  /// Dependency_id to parent module identifier and parent block
  ///
  /// # Example
  ///
  /// ```ignore
  /// let parent_module_id = parent_module.identifier();
  /// parent_module
  ///   .get_dependency_ids()
  ///   .map(|dependency_id| {
  ///     let parents_info = module_graph_partial
  ///       .dependency_id_to_parents
  ///       .get(dependency_id)
  ///       .unwrap();
  ///     assert_eq!(parents_info.module, parent_module_id);
  ///   })
  /// ```
  dependency_id_to_parents: rollback::DenseDependencyIdMap<DependencyParents>,
  // TODO try move condition as connection field
  connection_to_condition: rollback::DenseDependencyIdMap<DependencyCondition>,

  /************************** Modified by Seal Phase **********************/
  /// ModuleGraphModule indexed by `ModuleIdentifier`.
  /// modified here https://github.com/web-infra-dev/rspack/blob/9ae2f0f3be22370197cd9ed3308982f84f2bb738/crates/rspack_core/src/compilation/build_chunk_graph/code_splitter.rs#L1216
  module_graph_modules:
    rollback::OverlayMap<ModuleIdentifier, ModuleGraphModule, BuildHasherDefault<IdentifierHasher>>,

  /// Connection IDs are zero-based. Store `id + 1` as `NonZeroU32`
  /// so `Option<NonZeroU32>` can use zero for `None`, reducing each
  /// slot from 8 to 4 bytes.
  dependency_id_to_connection_id: rollback::DenseIdOverlayMap<DependencyId, NonZeroU32>,
  /// ModuleGraphConnection indexed by its own ID, including connections created during seal.
  /// modified here https://github.com/web-infra-dev/rspack/blob/9ae2f0f3be22370197cd9ed3308982f84f2bb738/crates/rspack_plugin_javascript/src/plugin/module_concatenation_plugin.rs#L820
  connections: rollback::DenseIdOverlayMap<ModuleGraphConnectionId, ModuleGraphConnection>,

  /***************** only Modified during Seal Phase ********************/
  // setting here https://github.com/web-infra-dev/rspack/blob/9ae2f0f3be22370197cd9ed3308982f84f2bb738/crates/rspack_plugin_javascript/src/plugin/side_effects_flag_plugin.rs#L318
  dep_meta_map: DependencyMetaMap,
}
impl ModuleGraphData {
  fn checkpoint(&mut self) {
    self.modules.checkpoint();
    self.module_graph_modules.checkpoint();
    self.connections.checkpoint();
    self.dependency_id_to_connection_id.checkpoint();
    // dep_meta_map is not used for build_module_graph
  }
  // reset to checkpoint
  fn recover(&mut self) {
    self.modules.reset();
    self.module_graph_modules.reset();
    self.connections.reset();
    self.dependency_id_to_connection_id.reset();
    // reset data to save memory
    self.dep_meta_map = DependencyMetaMap::default();
  }
}

#[derive(Debug, Default)]
pub struct ModuleGraph {
  pub(super) inner: ModuleGraphData,
}

impl ModuleGraph {
  // checkpoint
  pub fn checkpoint(&mut self) {
    self.inner.checkpoint()
  }
  // reset to last checkpoint
  pub fn reset(&mut self) {
    self.inner.recover()
  }

  #[doc(hidden)]
  pub fn dense_storage_stats(&self) -> [(&'static str, rollback::DenseStorageStats); 8] {
    let inner = &self.inner;
    let (dependency_id_to_connection_id, dependency_id_to_connection_id_overlay) =
      inner.dependency_id_to_connection_id.stats();
    let (connections, connections_overlay) = inner.connections.stats();
    [
      ("dependencies", inner.dependencies.stats()),
      (
        "dependency_id_to_parents",
        inner.dependency_id_to_parents.stats(),
      ),
      (
        "connection_to_condition",
        inner.connection_to_condition.stats(),
      ),
      ("dep_meta_map", inner.dep_meta_map.stats()),
      (
        "dependency_id_to_connection_id",
        dependency_id_to_connection_id,
      ),
      (
        "dependency_id_to_connection_id(overlay)",
        dependency_id_to_connection_id_overlay,
      ),
      ("connections", connections),
      ("connections(overlay)", connections_overlay),
    ]
  }
}

impl ModuleGraph {
  #[inline]
  pub fn is_lazy_dependency(&self, dependency: &DependencyId) -> bool {
    self.inner.lazy_dependencies.contains(dependency)
  }

  #[inline]
  pub fn add_lazy_dependency(&mut self, dependency: DependencyId) {
    self.inner.lazy_dependencies.insert(dependency);
  }

  #[inline]
  pub fn remove_lazy_dependency(&mut self, dependency: &DependencyId) -> bool {
    self.inner.lazy_dependencies.remove(dependency)
  }

  #[inline]
  pub fn modules_len(&self) -> usize {
    self.inner.modules.len()
  }

  #[inline]
  pub fn modules(&self) -> impl Iterator<Item = (&ModuleIdentifier, &ModuleRef)> {
    self.inner.modules.iter()
  }

  #[inline]
  pub fn modules_par(
    &self,
  ) -> impl rayon::prelude::ParallelIterator<Item = (&ModuleIdentifier, &ModuleRef)> {
    self.inner.modules.par_iter()
  }

  #[inline]
  pub fn modules_keys(&self) -> impl Iterator<Item = &ModuleIdentifier> {
    self.inner.modules.iter().map(|(k, _)| k)
  }

  #[inline]
  pub fn module_graph_modules(
    &self,
  ) -> impl Iterator<Item = (&ModuleIdentifier, &ModuleGraphModule)> {
    self.inner.module_graph_modules.iter()
  }

  // #[tracing::instrument(skip_all, fields(module = ?module_id))]
  pub fn get_outcoming_connections_by_module(
    &self,
    module_id: &ModuleIdentifier,
  ) -> IdentifierMap<Vec<&ModuleGraphConnection>> {
    let connections = self
      .module_graph_module_by_identifier(module_id)
      .expect("should have mgm")
      .outgoing_connections();

    let mut map: IdentifierMap<Vec<&ModuleGraphConnection>> =
      IdentifierMap::with_capacity_and_hasher(connections.len(), Default::default());
    for connection_id in connections {
      let con = self
        .connection_by_id(connection_id)
        .expect("should have connection");
      map.entry(*con.module_identifier()).or_default().push(con);
    }
    map
  }

  pub fn get_active_outcoming_connections_by_module(
    &self,
    module_id: &ModuleIdentifier,
    runtime: Option<&RuntimeSpec>,
    module_graph: &ModuleGraph,
    module_graph_cache: &ModuleGraphCacheArtifact,
    side_effects_state_artifact: &SideEffectsStateArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
  ) -> IdentifierMap<Vec<&ModuleGraphConnection>> {
    let connections = self
      .module_graph_module_by_identifier(module_id)
      .expect("should have mgm")
      .outgoing_connections();

    let mut map: IdentifierMap<Vec<&ModuleGraphConnection>> =
      IdentifierMap::with_capacity_and_hasher(connections.len(), Default::default());
    for connection_id in connections {
      let con = self
        .connection_by_id(connection_id)
        .expect("should have connection");
      if !con.is_active(
        module_graph,
        runtime,
        module_graph_cache,
        side_effects_state_artifact,
        exports_info_artifact,
      ) {
        continue;
      }
      map.entry(*con.module_identifier()).or_default().push(con);
    }
    map
  }

  // #[tracing::instrument(skip_all, fields(module = ?module_id))]
  pub fn get_incoming_connections_by_origin_module(
    &self,
    module_id: &ModuleIdentifier,
  ) -> IncomingConnectionsByOriginModule<'_> {
    let connections = self
      .module_graph_module_by_identifier(module_id)
      .expect("should have mgm")
      .incoming_connections();

    let mut map = IncomingConnectionsByOriginModule::with_capacity(connections.len());
    for connection_id in connections {
      let con = self
        .connection_by_id(connection_id)
        .expect("should have connection");
      map.push(con.original_module_identifier, con);
    }
    map
  }

  /// Remove dependency in mgm and target connection, return dependency_id and origin module identifier
  ///
  /// force will completely remove dependency, and you will not regenerate it from dependency_id
  pub fn revoke_dependency(
    &mut self,
    dep_id: &DependencyId,
    force: bool,
  ) -> Option<BuildDependency> {
    let original_module_identifier = self.get_parent_module(dep_id).copied();
    let module_identifier = self.module_identifier_by_dependency_id(dep_id).copied();
    let parent_block = self.get_parent_block(dep_id);

    if force {
      assert!(
        original_module_identifier.is_none_or(|id| self.inner.modules.get(&id).is_none()),
        "revoke the parent module before removing its dependencies"
      );
    }

    let connection_id = self.primary_connection_id(dep_id);
    if let Some(connection_id) = connection_id {
      self.inner.connections.remove(&connection_id);
      self.inner.dependency_id_to_connection_id.remove(dep_id);
    }
    if force {
      self.inner.lazy_dependencies.remove(dep_id);
      self.inner.dependencies.remove(dep_id);
      self.inner.dependency_id_to_parents.remove(dep_id);
      self.inner.connection_to_condition.remove(dep_id);
      if let Some(b_id) = parent_block
        && let Some(block) = self.inner.blocks.get_mut(&b_id)
      {
        // Shared blocks may also be retained by another module or a rollback entry.
        if let Some(block) = Arc::get_mut(block) {
          block.remove_dependency_id(*dep_id);
        } else {
          *block = Arc::new(block.without_dependency(*dep_id));
        }
      }
    }

    // remove outgoing from original module graph module
    if let Some(original_module_identifier) = &original_module_identifier
      && let Some(mgm) =
        try_get_module_graph_module_mut_by_identifier(self, original_module_identifier)
    {
      if let Some(connection_id) = connection_id {
        mgm.remove_outgoing_connection(&connection_id);
      }
      if force {
        mgm.all_dependencies_mut().retain(|id| id != dep_id);
      }
    }
    // remove incoming from module graph module
    if let Some(module_identifier) = &module_identifier
      && let Some(mgm) = try_get_module_graph_module_mut_by_identifier(self, module_identifier)
      && let Some(connection_id) = connection_id
    {
      mgm.remove_incoming_connection(&connection_id);
    }

    Some((*dep_id, original_module_identifier))
  }

  pub fn revoke_module(&mut self, module_id: &ModuleIdentifier) -> Vec<BuildDependency> {
    let mut blocks = self
      .module_by_identifier(module_id)
      .map_or_default(|m| m.get_block_ids().copied().collect::<Vec<_>>());

    let (incoming_connections, all_dependencies) = self
      .module_graph_module_by_identifier(module_id)
      .map_or_default(|mgm| {
        (
          mgm
            .incoming_connections()
            .iter()
            .filter_map(|id| self.connection_by_id(id))
            .map(|con| con.dependency_id)
            .collect::<Vec<_>>(),
          mgm.all_dependencies().to_vec(),
        )
      });

    self.inner.modules.remove(module_id);
    self.inner.module_graph_modules.remove(module_id);

    while let Some(block_id) = blocks.pop() {
      if let Some(block) = self.inner.blocks.remove(&block_id) {
        blocks.extend(block.get_block_ids().copied());
      }
    }

    for dep_id in all_dependencies {
      self.revoke_dependency(&dep_id, true);
    }

    incoming_connections
      .iter()
      .filter_map(|dep_id| self.revoke_dependency(dep_id, false))
      .collect()
  }

  pub fn add_module_graph_module(&mut self, module_graph_module: ModuleGraphModule) {
    self
      .inner
      .module_graph_modules
      .insert(module_graph_module.module_identifier, module_graph_module);
  }

  /// Make sure both source and target module are exists in module graph
  pub fn clone_module_attributes(
    compilation: &mut Compilation,
    source_module: &ModuleIdentifier,
    target_module: &ModuleIdentifier,
  ) {
    let module_graph = compilation.get_module_graph_mut();
    let old_mgm = module_graph
      .module_graph_module_by_identifier(source_module)
      .expect("should have mgm");

    // Using this tuple to avoid violating rustc borrow rules
    let assign_tuple = (
      old_mgm.post_order_index,
      old_mgm.pre_order_index,
      old_mgm.depth,
    );
    let new_mgm = module_graph.module_graph_module_by_identifier_mut(target_module);
    new_mgm.post_order_index = assign_tuple.0;
    new_mgm.pre_order_index = assign_tuple.1;
    new_mgm.depth = assign_tuple.2;

    let exports_info = compilation
      .exports_info_artifact
      .get_exports_info(source_module);
    compilation
      .exports_info_artifact
      .set_exports_info(*target_module, exports_info);

    let is_async = ModuleGraph::is_async(&compilation.async_modules_artifact, source_module);
    ModuleGraph::set_async(
      &mut compilation.async_modules_artifact,
      *target_module,
      is_async,
    );
  }

  pub fn move_module_connections(
    &mut self,
    old_module: &ModuleIdentifier,
    new_module: &ModuleIdentifier,
    filter_connection: impl Fn(&ModuleGraphConnection, &dyn Dependency) -> bool,
  ) {
    if old_module == new_module {
      return;
    }

    // Outgoing connections
    let outgoing_connections = self
      .module_graph_module_by_identifier(old_module)
      .expect("should have mgm")
      .outgoing_connections()
      .clone();
    let mut affected_outgoing_connection = vec![];
    for connection_id in outgoing_connections {
      let connection = self
        .connection_by_id(&connection_id)
        .expect("should have connection");
      let dependency = self.dependency_by_id(&connection.dependency_id);
      if filter_connection(connection, dependency) {
        let connection = self
          .connection_by_id_mut(&connection_id)
          .expect("should have connection");
        connection.original_module_identifier = Some(*new_module);
        affected_outgoing_connection.push(connection_id);
      }
    }

    let old_mgm = self.module_graph_module_by_identifier_mut(old_module);
    for connection_id in &affected_outgoing_connection {
      old_mgm.remove_outgoing_connection(connection_id);
    }

    let new_mgm = self.module_graph_module_by_identifier_mut(new_module);
    for connection_id in affected_outgoing_connection {
      new_mgm.add_outgoing_connection(connection_id);
    }

    // Incoming connections
    let incoming_connections = self
      .module_graph_module_by_identifier(old_module)
      .expect("should have mgm")
      .incoming_connections()
      .clone();
    let mut affected_incoming_connection = vec![];
    for connection_id in incoming_connections {
      let connection = self
        .connection_by_id(&connection_id)
        .expect("should have connection");
      let dependency = self.dependency_by_id(&connection.dependency_id);
      if filter_connection(connection, dependency) {
        let connection = self
          .connection_by_id_mut(&connection_id)
          .expect("should have connection");
        connection.set_module_identifier(*new_module);
        affected_incoming_connection.push(connection_id);
      }
    }

    let old_mgm = self.module_graph_module_by_identifier_mut(old_module);
    for connection_id in &affected_incoming_connection {
      old_mgm.remove_incoming_connection(connection_id);
    }

    let new_mgm = self.module_graph_module_by_identifier_mut(new_module);
    for connection_id in affected_incoming_connection {
      new_mgm.add_incoming_connection(connection_id);
    }
  }

  pub fn get_depth(&self, module_id: &ModuleIdentifier) -> Option<usize> {
    self
      .module_graph_module_by_identifier(module_id)
      .and_then(|mgm| mgm.depth)
  }

  pub fn set_depth_if_lower(&mut self, module_id: &ModuleIdentifier, depth: usize) -> bool {
    let mgm = self.module_graph_module_by_identifier_mut(module_id);
    match mgm.depth {
      Some(cur_depth) if cur_depth <= depth => false,
      _ => {
        mgm.depth = Some(depth);
        true
      }
    }
  }

  pub fn add_module(&mut self, module: ModuleRef) {
    self.inner.modules.insert(module.identifier(), module);
  }

  pub fn add_block(&mut self, block: AsyncDependenciesBlockRef) {
    let previous = self.inner.blocks.insert(block.identifier(), block);
    debug_assert!(previous.is_none(), "duplicate async block slot");
  }

  pub fn set_parents(&mut self, dependency_id: DependencyId, parents: DependencyParents) {
    self
      .inner
      .dependency_id_to_parents
      .insert(dependency_id, parents);
  }

  #[inline]
  pub fn get_parent_module(&self, dependency_id: &DependencyId) -> Option<&ModuleIdentifier> {
    self
      .inner
      .dependency_id_to_parents
      .get(dependency_id)
      .map(|p| &p.module)
  }

  #[inline]
  pub fn get_parent_block(&self, dependency_id: &DependencyId) -> Option<AsyncDependenciesBlockId> {
    let parents = self.inner.dependency_id_to_parents.get(dependency_id)?;
    Some(AsyncDependenciesBlockId::from_parts(
      parents.module,
      parents.block?,
    ))
  }

  #[inline]
  pub fn get_parent_block_index(&self, dependency_id: &DependencyId) -> Option<usize> {
    self
      .inner
      .dependency_id_to_parents
      .get(dependency_id)
      .map(|p| p.index_in_block as usize)
  }

  pub fn block_by_id(
    &self,
    block_id: &AsyncDependenciesBlockId,
  ) -> Option<&AsyncDependenciesBlock> {
    self.inner.blocks.get(block_id).map(AsRef::as_ref)
  }

  pub fn block_by_id_expect(&self, block_id: &AsyncDependenciesBlockId) -> &AsyncDependenciesBlock {
    self
      .inner
      .blocks
      .get(block_id)
      .expect("should insert block before get it")
  }

  pub fn blocks(&self) -> &AsyncDependenciesBlockIdMap<AsyncDependenciesBlockRef> {
    &self.inner.blocks
  }

  pub fn dependencies(&self) -> impl Iterator<Item = (DependencyId, &(dyn Dependency + 'static))> {
    self
      .inner
      .dependencies
      .iter()
      .map(|(id, dependency)| (id, dependency.as_ref()))
  }

  pub fn add_dependency(&mut self, dependency: BoxDependency) {
    self.add_dependency_ref(dependency.shareable());
  }

  pub(crate) fn add_dependency_ref(&mut self, dependency: DependencyRef) {
    self.inner.dependencies.insert(*dependency.id(), dependency);
  }

  #[inline]
  pub(crate) fn dependency_ref_by_id(&self, dependency_id: &DependencyId) -> &DependencyRef {
    self
      .inner
      .dependencies
      .get(dependency_id)
      .unwrap_or_else(|| panic!("Dependency with ID {dependency_id:?} not found"))
  }

  /// Get a dependency by ID, panicking if not found.
  ///
  /// When a module or block is available, prefer [`DependenciesBlock::get_dependencies`]
  /// to access its dependency objects directly.
  ///
  /// **PREFERRED METHOD** when only an ID is available in internal Rust code, including:
  /// - Core compilation logic
  /// - All plugins (`rspack_plugin_*`)
  /// - Stats generation, code generation, runtime templates
  /// - Chunk graph building, export analysis
  /// - Module graph building operations
  /// - Any internal operations where dependencies should exist
  ///
  /// Dependencies should always be accessible in internal operations, so this
  /// method enforces that invariant with a clear panic message if violated.
  ///
  /// **Only the binding layer (`rspack_binding_api`) should use `internal::try_dependency_by_id()`**
  /// for graceful handling of missing dependencies in external APIs.
  #[inline]
  pub fn dependency_by_id(&self, dependency_id: &DependencyId) -> &(dyn Dependency + 'static) {
    self.dependency_ref_by_id(dependency_id).as_ref()
  }

  /// Uniquely identify a module by its dependency
  #[inline]
  pub fn module_graph_module_by_dependency_id(
    &self,
    id: &DependencyId,
  ) -> Option<&ModuleGraphModule> {
    self
      .module_identifier_by_dependency_id(id)
      .and_then(|module_identifier| self.module_graph_module_by_identifier(module_identifier))
  }

  #[inline(always)]
  pub fn module_identifier_by_dependency_id(
    &self,
    dep_id: &DependencyId,
  ) -> Option<&ModuleIdentifier> {
    self
      .connection_by_dependency_id(dep_id)
      .map(|con| con.module_identifier())
  }

  #[inline]
  pub fn get_module_by_dependency_id(&self, dep_id: &DependencyId) -> Option<&ModuleRef> {
    self
      .module_identifier_by_dependency_id(dep_id)
      .and_then(|module_id| self.inner.modules.get(module_id))
  }

  fn insert_connection(&mut self, connection: ModuleGraphConnection) {
    let module_id = *connection.module_identifier();
    let origin_module_id = connection.original_module_identifier;
    let connection_id = connection.id;

    // add to connections list
    self.inner.connections.insert(connection_id, connection);

    // set to module incoming connection
    {
      let mgm = self.module_graph_module_by_identifier_mut(&module_id);

      mgm.add_incoming_connection(connection_id);
    }

    // set to origin module outgoing connection
    if let Some(identifier) = origin_module_id {
      let original_mgm = self.module_graph_module_by_identifier_mut(&identifier);
      original_mgm.add_outgoing_connection(connection_id);
    };
  }

  /// Add a connection between two module graph modules, if a connection exists, then it will be reused.
  pub fn set_resolved_module(
    &mut self,
    original_module_identifier: Option<ModuleIdentifier>,
    dependency_id: DependencyId,
    module_identifier: ModuleIdentifier,
  ) -> Result<()> {
    if self.connection_by_dependency_id(&dependency_id).is_some() {
      return Ok(());
    }
    let dependency = self.dependency_by_id(&dependency_id);
    let is_module_dependency =
      dependency.as_module_dependency().is_some() || dependency.as_context_dependency().is_some();
    let condition = dependency
      .as_module_dependency()
      .and_then(|dep| dep.get_condition());
    if !is_module_dependency {
      return Ok(());
    }

    let conditional = condition.is_some();
    let new_connection = ModuleGraphConnection::new(
      self.next_connection_id(),
      dependency_id,
      original_module_identifier,
      module_identifier,
      conditional,
    );
    let encoded_id = new_connection
      .id
      .checked_add(1)
      .and_then(NonZeroU32::new)
      .expect("too many module graph connections");
    if let Some(condition) = condition {
      self
        .inner
        .connection_to_condition
        .insert(dependency_id, condition);
    }
    self
      .inner
      .dependency_id_to_connection_id
      .insert(dependency_id, encoded_id);
    self.insert_connection(new_connection);

    Ok(())
  }

  /// Uniquely identify a module by its identifier and return the aliased reference
  pub fn module_by_identifier(&self, identifier: &ModuleIdentifier) -> Option<&ModuleRef> {
    self.inner.modules.get(identifier)
  }

  /// Uniquely identify a module graph module by its module's identifier and return the aliased reference
  pub fn module_graph_module_by_identifier(
    &self,
    identifier: &ModuleIdentifier,
  ) -> Option<&ModuleGraphModule> {
    self.inner.module_graph_modules.get(identifier)
  }

  /// Get a mutable module graph module by identifier, panicking if not found.
  ///
  /// **PREFERRED METHOD**: Use this for all internal code where the module graph module
  /// should exist. This enforces the invariant with a clear panic message if violated.
  ///
  /// Only use `try_module_graph_module_by_identifier_mut()` when you need to handle missing modules.
  pub fn module_graph_module_by_identifier_mut(
    &mut self,
    identifier: &ModuleIdentifier,
  ) -> &mut ModuleGraphModule {
    self
      .inner
      .module_graph_modules
      .get_mut(identifier)
      .unwrap_or_else(|| panic!("ModuleGraphModule with identifier {identifier:?} not found"))
  }

  pub fn get_ordered_outgoing_connections(
    &self,
    module_identifier: &ModuleIdentifier,
  ) -> impl Iterator<Item = &ModuleGraphConnection> {
    self
      .module_graph_module_by_identifier(module_identifier)
      .map(|m| {
        m.all_dependencies()
          .iter()
          .filter_map(|dep_id| self.connection_by_dependency_id(dep_id))
      })
      .into_iter()
      .flatten()
  }

  pub fn get_outgoing_deps_in_order(
    &self,
    module_identifier: &ModuleIdentifier,
  ) -> impl Iterator<Item = &DependencyId> {
    self
      .module_graph_module_by_identifier(module_identifier)
      .map(|m| {
        m.all_dependencies()
          .iter()
          .filter(|dep_id| self.connection_by_dependency_id(dep_id).is_some())
      })
      .into_iter()
      .flatten()
  }

  #[inline(always)]
  fn primary_connection_id(&self, dependency_id: &DependencyId) -> Option<ModuleGraphConnectionId> {
    let encoded_id = self
      .inner
      .dependency_id_to_connection_id
      .get(dependency_id)?;
    Some((encoded_id.get() - 1).into())
  }

  #[inline(always)]
  pub fn connection_by_dependency_id(
    &self,
    dependency_id: &DependencyId,
  ) -> Option<&ModuleGraphConnection> {
    let connection_id = self.primary_connection_id(dependency_id)?;
    self.connection_by_id(&connection_id)
  }

  #[inline]
  pub fn connection_by_id(
    &self,
    connection_id: &ModuleGraphConnectionId,
  ) -> Option<&ModuleGraphConnection> {
    self.inner.connections.get(connection_id)
  }

  #[inline]
  fn connection_by_id_mut(
    &mut self,
    connection_id: &ModuleGraphConnectionId,
  ) -> Option<&mut ModuleGraphConnection> {
    self.inner.connections.get_mut(connection_id)
  }

  // The next slot follows both the checkpoint and the current overlay.
  // Discarding the overlay also discards its allocated ID range.
  pub(crate) fn next_connection_id(&self) -> ModuleGraphConnectionId {
    let id: u32 = self
      .inner
      .connections
      .next_index()
      .try_into()
      .expect("too many module graph connections");
    ModuleGraphConnectionId::from(id)
  }

  /// Attach independent copies of outgoing connections to a concatenated module,
  /// without changing the original connections or their dependency lookup.
  pub fn batch_copy_connections(
    &mut self,
    original_module_identifier: ModuleIdentifier,
    connection_ids: Vec<ModuleGraphConnectionId>,
  ) {
    if connection_ids.is_empty() {
      return;
    }
    let start_id: u32 = self
      .inner
      .connections
      .next_index()
      .try_into()
      .expect("too many module graph connections");
    let count = connection_ids.len();
    let end_id = start_id
      .checked_add(u32::try_from(count).expect("too many connections to copy"))
      .expect("too many module graph connections");
    let inner = &mut self.inner;
    inner
      .module_graph_modules
      .get_mut(&original_module_identifier)
      .expect("should have mgm")
      .reserve_outgoing_connections(count);
    for (next_id, connection_id) in (start_id..end_id).zip(connection_ids) {
      let mut connection = inner
        .connections
        .get(&connection_id)
        .expect("should have connection")
        .clone();
      let connection_id = ModuleGraphConnectionId::from(next_id);
      connection.id = connection_id;
      connection.original_module_identifier = Some(original_module_identifier);
      let module_identifier = *connection.module_identifier();
      inner.connections.insert(connection_id, connection);
      inner
        .module_graph_modules
        .get_mut(&module_identifier)
        .expect("should have mgm")
        .add_incoming_connection(connection_id);
    }
    let origin_mgm = inner
      .module_graph_modules
      .get_mut(&original_module_identifier)
      .expect("should have mgm");
    for id in start_id..end_id {
      origin_mgm.add_outgoing_connection(ModuleGraphConnectionId::from(id));
    }
  }
  #[inline(always)]
  pub fn get_resolved_module(&self, dependency_id: &DependencyId) -> Option<&ModuleIdentifier> {
    match self.connection_by_dependency_id(dependency_id) {
      Some(connection) => Some(&connection.resolved_module),
      None => None,
    }
  }

  pub fn connection_by_dependency_id_mut(
    &mut self,
    dependency_id: &DependencyId,
  ) -> Option<&mut ModuleGraphConnection> {
    let connection_id = self.primary_connection_id(dependency_id)?;
    self.connection_by_id_mut(&connection_id)
  }

  pub fn get_pre_order_index(&self, module_id: &ModuleIdentifier) -> Option<u32> {
    self
      .module_graph_module_by_identifier(module_id)
      .and_then(|mgm| mgm.pre_order_index)
  }

  pub fn get_post_order_index(&self, module_id: &ModuleIdentifier) -> Option<u32> {
    self
      .module_graph_module_by_identifier(module_id)
      .and_then(|mgm| mgm.post_order_index)
  }

  pub fn get_issuer(&self, module_id: &ModuleIdentifier) -> Option<&ModuleRef> {
    self
      .module_graph_module_by_identifier(module_id)
      .and_then(|mgm| mgm.issuer().get_module(self))
  }

  pub fn is_optional(
    &self,
    module_id: &ModuleIdentifier,
    module_graph_cache: &ModuleGraphCacheArtifact,
    side_effects_state_artifact: &SideEffectsStateArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
  ) -> bool {
    let mut has_connections = false;
    for connection in self.get_incoming_connections(module_id) {
      let dependency = self.dependency_by_id(&connection.dependency_id);
      let Some(module_dependency) = dependency.as_module_dependency() else {
        return false;
      };
      if !module_dependency.get_optional()
        || !connection.is_target_active(
          self,
          None,
          module_graph_cache,
          side_effects_state_artifact,
          exports_info_artifact,
        )
      {
        return false;
      }
      has_connections = true;
    }
    has_connections
  }

  pub fn is_async(
    async_modules_artifact: &AsyncModulesArtifact,
    module_id: &ModuleIdentifier,
  ) -> bool {
    async_modules_artifact.contains(module_id)
  }

  pub fn is_deferred(
    &self,
    imported_by_defer_modules_artifact: &ImportedByDeferModulesArtifact,
    module_id: &ModuleIdentifier,
  ) -> bool {
    let imported_by_defer = imported_by_defer_modules_artifact.contains(module_id);
    if !imported_by_defer {
      return false;
    }
    let module = self
      .module_by_identifier(module_id)
      .expect("should have module");
    !module.build_meta().has_top_level_await()
  }

  pub fn set_async(
    async_modules_artifact: &mut AsyncModulesArtifact,
    module_id: ModuleIdentifier,
    is_async: bool,
  ) -> bool {
    let original = Self::is_async(async_modules_artifact, &module_id);
    if original == is_async {
      return false;
    }
    if original {
      async_modules_artifact.remove(&module_id)
    } else {
      async_modules_artifact.insert(module_id)
    }
  }

  pub fn get_outgoing_connections(
    &self,
    module_id: &ModuleIdentifier,
  ) -> impl Iterator<Item = &ModuleGraphConnection> + Clone {
    self
      .module_graph_module_by_identifier(module_id)
      .map(|mgm| {
        mgm
          .outgoing_connections()
          .iter()
          .filter_map(|id| self.connection_by_id(id))
      })
      .into_iter()
      .flatten()
  }

  pub fn get_incoming_connections(
    &self,
    module_id: &ModuleIdentifier,
  ) -> impl Iterator<Item = &ModuleGraphConnection> + Clone {
    self
      .module_graph_module_by_identifier(module_id)
      .map(|mgm| {
        mgm
          .incoming_connections()
          .iter()
          .filter_map(|id| self.connection_by_id(id))
      })
      .into_iter()
      .flatten()
  }

  /// We can't insert all sort of things into one hashmap like javascript, so we create different
  /// hashmap to store different kinds of meta.
  #[inline]
  pub fn get_dep_meta_if_existing(&self, id: &DependencyId) -> Option<&DependencyExtraMeta> {
    self.inner.dep_meta_map.get(id)
  }

  pub fn reserve_dependency_extra_meta(&mut self, total: usize) {
    let values = &mut self.inner.dep_meta_map.values;
    values.reserve_exact(total.saturating_sub(values.len()));
  }

  pub fn set_dependency_extra_meta(&mut self, dep_id: DependencyId, extra: DependencyExtraMeta) {
    self.inner.dep_meta_map.insert(dep_id, extra);
  }

  pub fn can_update_module(&self, dep_id: &DependencyId, module_id: &ModuleIdentifier) -> bool {
    let connection = self
      .connection_by_dependency_id(dep_id)
      .expect("should have connection");
    connection.module_identifier() != module_id
  }

  pub fn do_update_module(&mut self, dep_id: &DependencyId, module_id: &ModuleIdentifier) {
    let connection = self
      .connection_by_dependency_id_mut(dep_id)
      .unwrap_or_else(|| panic!("{dep_id:?}"));
    let old_module_identifier = *connection.module_identifier();
    let connection_id = connection.id;
    connection.set_module_identifier(*module_id);

    // remove connection from old module mgm incoming connections
    let old_mgm = self.module_graph_module_by_identifier_mut(&old_module_identifier);
    old_mgm.remove_incoming_connection(&connection_id);

    // add connection to updated module mgm incoming connections
    let new_mgm = self.module_graph_module_by_identifier_mut(module_id);
    new_mgm.add_incoming_connection(connection_id);
  }

  pub fn get_optimization_bailout_mut(
    &mut self,
    id: &ModuleIdentifier,
  ) -> &mut Vec<OptimizationBailoutItem> {
    let mgm = self.module_graph_module_by_identifier_mut(id);
    mgm.optimization_bailout_mut()
  }

  pub fn get_optimization_bailout(&self, id: &ModuleIdentifier) -> &Vec<OptimizationBailoutItem> {
    let mgm = self
      .module_graph_module_by_identifier(id)
      .expect("should have module graph module");
    &mgm.optimization_bailout
  }

  pub fn get_condition_state(
    &self,
    connection: &ModuleGraphConnection,
    runtime: Option<&RuntimeSpec>,
    module_graph_cache: &ModuleGraphCacheArtifact,
    side_effects_state_artifact: &SideEffectsStateArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
  ) -> ConnectionState {
    let condition = self
      .inner
      .connection_to_condition
      .get(&connection.dependency_id)
      .expect("should have condition");
    condition.get_connection_state(
      connection,
      runtime,
      self,
      module_graph_cache,
      side_effects_state_artifact,
      exports_info_artifact,
    )
  }

  pub fn is_connection_active(
    &self,
    connection: &ModuleGraphConnection,
    runtime: Option<&RuntimeSpec>,
    module_graph_cache: &ModuleGraphCacheArtifact,
    side_effects_state_artifact: &SideEffectsStateArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
  ) -> bool {
    let condition = self
      .inner
      .connection_to_condition
      .get(&connection.dependency_id)
      .expect("should have condition");
    condition.is_connection_active(
      connection,
      runtime,
      self,
      module_graph_cache,
      side_effects_state_artifact,
      exports_info_artifact,
    )
  }

  /// Apply a deterministic list of root replacements and copies. The old
  /// connections remain usable in chunks where their source was not replaced.
  pub fn batch_rewire_groups<T: AsRef<[ModuleGraphConnectionId]> + Sync>(
    &mut self,
    moves: &[(ModuleIdentifier, ModuleIdentifier, T, T)],
    copies: &[(ModuleIdentifier, Vec<ModuleGraphConnectionId>)],
  ) {
    // Redirect both ends, including references between replacement roots.
    let inner = &mut self.inner;
    let edges = &mut inner.connections;
    let modules = &mut inner.module_graph_modules;
    let mut next = u32::try_from(edges.next_index()).expect("too many connections");
    let starts: Vec<_> = copies
      .iter()
      .map(|(_, ids)| {
        let start = next;
        next = next
          .checked_add(u32::try_from(ids.len()).expect("too many copies"))
          .expect("too many connections");
        start
      })
      .collect();
    // The next ID range is known before writing. Resolve new targets before
    // copying and use the original slice order for every assigned ID.
    let (targets, _) = rayon::join(
      || {
        for (_, new, _, inc) in moves {
          for id in inc.as_ref() {
            edges
              .get_mut(id)
              .expect("incoming")
              .set_module_identifier(*new);
          }
        }
        // Only snapshot target IDs. The edge table owns the single copy of
        // each new connection, including conditional and resolved metadata.
        copies
          .par_iter()
          .map(|(_, ids)| {
            ids
              .iter()
              .map(|id| *edges.get(id).expect("inner connection").module_identifier())
              .collect::<Vec<_>>()
          })
          .collect::<Vec<_>>()
      },
      || {
        for (_, new, out, inc) in moves {
          let m = modules.get_mut(new).expect("new module");
          m.reserve_outgoing_connections(out.as_ref().len());
          for &id in out.as_ref() {
            m.add_outgoing_connection(id);
          }
          for &id in inc.as_ref() {
            m.add_incoming_connection(id);
          }
        }
        for (root, _, out, inc) in moves {
          let m = modules.get_mut(root).expect("root");
          for id in out.as_ref() {
            m.remove_outgoing_connection(id);
          }
          for id in inc.as_ref() {
            m.remove_incoming_connection(id);
          }
        }
      },
    );
    // Adjacency lists and the edge table are independent here. Preserve the
    // insertion order at both ends, even when several roots refer to one target.
    rayon::join(
      || {
        for (_, new, out, _) in moves {
          for id in out.as_ref() {
            edges
              .get_mut(id)
              .expect("outgoing")
              .original_module_identifier = Some(*new);
          }
        }
        for ((source, ids), &start) in copies.iter().zip(&starts) {
          for (offset, id) in ids.iter().enumerate() {
            let mut edge = edges.get(id).expect("inner connection").clone();
            edge.id = (start + offset as u32).into();
            edge.original_module_identifier = Some(*source);
            edges.insert(edge.id, edge);
          }
        }
      },
      || {
        for (((source, _), batch), &start) in copies.iter().zip(&targets).zip(&starts) {
          let m = modules.get_mut(source).expect("copy source");
          m.reserve_outgoing_connections(batch.len());
          for offset in 0..batch.len() {
            m.add_outgoing_connection((start + offset as u32).into());
          }
          for (offset, target) in batch.iter().enumerate() {
            modules
              .get_mut(target)
              .expect("target")
              .add_incoming_connection((start + offset as u32).into());
          }
        }
      },
    );
  }

  pub fn batch_set_connections_original_module(
    &mut self,
    tasks: impl IntoIterator<Item = (ModuleGraphConnectionId, ModuleIdentifier)>,
  ) {
    for (connection_id, original_module_identifier) in tasks {
      self
        .connection_by_id_mut(&connection_id)
        .expect("should have connection")
        .original_module_identifier = Some(original_module_identifier);
    }
  }

  pub fn batch_set_connections_module(
    &mut self,
    tasks: impl IntoIterator<Item = (ModuleGraphConnectionId, ModuleIdentifier)>,
  ) {
    for (connection_id, module_identifier) in tasks {
      self
        .connection_by_id_mut(&connection_id)
        .expect("should have connection")
        .set_module_identifier(module_identifier);
    }
  }

  pub fn batch_add_connections<T: AsRef<[ModuleGraphConnectionId]>>(
    &mut self,
    tasks: impl IntoIterator<Item = (ModuleIdentifier, T, T)>,
  ) {
    for (mid, outgoings, incomings) in tasks {
      let mgm = self
        .inner
        .module_graph_modules
        .get_mut(&mid)
        .expect("should have mgm");
      let outgoings = outgoings.as_ref();
      mgm.reserve_outgoing_connections(outgoings.len());
      for &outgoing in outgoings {
        mgm.add_outgoing_connection(outgoing);
      }
      for &incoming in incomings.as_ref() {
        mgm.add_incoming_connection(incoming);
      }
    }
  }

  pub fn batch_remove_connections<T: AsRef<[ModuleGraphConnectionId]>>(
    &mut self,
    tasks: impl IntoIterator<Item = (ModuleIdentifier, T, T)>,
  ) {
    for (mid, outgoings, incomings) in tasks {
      let mgm = self
        .inner
        .module_graph_modules
        .get_mut(&mid)
        .expect("should have mgm");
      for outgoing in outgoings.as_ref() {
        mgm.remove_outgoing_connection(outgoing);
      }
      for incoming in incomings.as_ref() {
        mgm.remove_incoming_connection(incoming);
      }
    }
  }

  pub fn batch_set_export_info_used_name(
    &mut self,
    exports_info_artifact: &mut ExportsInfoArtifact,
    tasks: Vec<(ExportInfo, UsedNameItem)>,
  ) {
    for (export_info, used_name) in tasks {
      export_info
        .as_data_mut(exports_info_artifact)
        .set_used_name(used_name);
    }
  }
}
