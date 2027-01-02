//!  There are methods whose verb is `ChunkGraphChunk`

use std::{collections::VecDeque, fmt, hash::BuildHasherDefault};

use hashbrown::HashTable;
use hashlink::LinkedHashMap;
use indexmap::IndexMap;
use itertools::Itertools;
use rspack_collections::{IdentifierHasher, IdentifierLinkedMap, IdentifierMap, IdentifierSet};
use rspack_hash::RspackHasher;
use rspack_util::fx_hash::FxIndexSet;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Serialize, Serializer};
use ustr::Ustr;

use crate::{
  Chunk, ChunkByUkey, ChunkGraph, ChunkGraphModule, ChunkGroupByUkey, ChunkGroupUkey, ChunkUkey,
  Compilation, ConnectionState, ExportsInfoArtifact, Module, ModuleGraph, ModuleGraphCacheArtifact,
  ModuleGraphModule, ModuleIdentifier, ModuleRef, RuntimeGlobals, RuntimeModule,
  SideEffectsStateArtifact, SourceType, find_graph_roots,
};

#[derive(Debug, Default)]
pub struct ChunkSizeOptions {
  // constant overhead for a chunk
  pub chunk_overhead: Option<f64>,
  // multiplicator for initial chunks
  pub entry_chunk_multiplicator: Option<f64>,
}

pub type ChunkIdMap<V> =
  std::collections::HashMap<ChunkId, V, BuildHasherDefault<IdentifierHasher>>;
pub type IndexChunkIdMap<V> = IndexMap<ChunkId, V, BuildHasherDefault<IdentifierHasher>>;
pub type ChunkIdSet = std::collections::HashSet<ChunkId, BuildHasherDefault<IdentifierHasher>>;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ChunkId(Ustr);

impl From<String> for ChunkId {
  fn from(s: String) -> Self {
    Self(s.into())
  }
}

impl From<&str> for ChunkId {
  fn from(s: &str) -> Self {
    Self(s.into())
  }
}

impl fmt::Display for ChunkId {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "{}", self.0)
  }
}

impl Serialize for ChunkId {
  fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
  where
    S: Serializer,
  {
    if let Some(n) = self.as_number() {
      serializer.serialize_u32(n)
    } else {
      serializer.serialize_str(self.0.as_str())
    }
  }
}

impl ChunkId {
  pub fn as_number(&self) -> Option<u32> {
    rspack_util::numeric_id_value(self.0.as_str())
  }

  pub fn as_str(&self) -> &str {
    self.0.as_str()
  }
}

impl rspack_hash::RspackHash for ChunkId {
  fn hash(&self, state: &mut RspackHasher) {
    self.0.as_str().hash(state);
  }
}

#[derive(Debug, Clone, Default)]
pub struct ChunkGraphChunk {
  /// URI of modules => ChunkGroupUkey
  ///
  /// use `LinkedHashMap` to keep the ordered from entry array.
  pub(super) entry_modules: IdentifierLinkedMap<ChunkGroupUkey>,
  pub(super) modules: IdentifierSet,
  pub(super) runtime_modules: Vec<ModuleIdentifier>,

  pub(super) source_types_by_module: Option<IdentifierMap<FxHashSet<SourceType>>>,
}

impl ChunkGraphChunk {
  pub fn modules(&self) -> &IdentifierSet {
    &self.modules
  }

  /// Transfer a first traversal's forward edges. The caller builds the reverse
  /// edges in the same batch, partitioned by module for highly shared chunks.
  pub(crate) fn set_initial_modules(&mut self, modules: IdentifierSet) {
    self.modules = modules;
  }

  pub(crate) fn runtime_modules(&self) -> &[ModuleIdentifier] {
    &self.runtime_modules
  }

  pub(crate) fn entry_modules(&self) -> &IdentifierLinkedMap<ChunkGroupUkey> {
    &self.entry_modules
  }
}

fn get_modules_size<'a>(
  modules: impl Iterator<Item = &'a ModuleRef>,
  compilation: &Compilation,
) -> f64 {
  let mut size = 0f64;
  let module_graph = compilation.get_module_graph();
  for module in modules {
    for source_type in module.source_types(module_graph) {
      size += module.size(Some(source_type));
    }
  }
  size
}

struct ChunkRootDependencies<'a> {
  module_graph: &'a ModuleGraph,
  module_graph_cache: &'a ModuleGraphCacheArtifact,
  side_effects_state_artifact: &'a SideEffectsStateArtifact,
  exports_info_artifact: &'a ExportsInfoArtifact,
}

impl ChunkRootDependencies<'_> {
  // Keep each visitor specialized so the single-origin callbacks don't
  // introduce an indirect call per edge in the general graph search.
  fn visit(
    &self,
    mgm: &ModuleGraphModule,
    add_dependency: &mut (impl FnMut(ModuleIdentifier) + ?Sized),
  ) {
    // A plain loop keeps this hot path independent of whether the
    // `get_outgoing_connections` iterator adapters get inlined.
    for connection_id in mgm.outgoing_connections() {
      let Some(connection) = self.module_graph.connection_by_id(connection_id) else {
        continue;
      };
      // https://github.com/webpack/webpack/blob/1f99ad6367f2b8a6ef17cce0e058f7a67fb7db18/lib/ChunkGraph.js#L290
      match connection.active_state(
        self.module_graph,
        None,
        self.module_graph_cache,
        self.side_effects_state_artifact,
        self.exports_info_artifact,
      ) {
        ConnectionState::Active(false) => {}
        ConnectionState::TransitiveOnly => {
          if let Some(target) = self
            .module_graph
            .module_graph_module_by_identifier(connection.module_identifier())
          {
            self.visit(target, add_dependency);
          }
        }
        _ => add_dependency(*connection.module_identifier()),
      }
    }
  }
}

impl ChunkGraph {
  pub(crate) fn reserve_chunks(&mut self, total: usize) {
    self
      .chunk_graph_chunk_by_chunk_ukey
      .reserve(total.saturating_sub(self.chunk_graph_chunk_by_chunk_ukey.len()));
  }

  pub fn add_chunk(&mut self, chunk_ukey: ChunkUkey) {
    self
      .chunk_graph_chunk_by_chunk_ukey
      .entry(chunk_ukey)
      .or_default();
  }

  pub fn remove_chunk(&mut self, chunk_ukey: &ChunkUkey) -> Option<ChunkGraphChunk> {
    self.chunk_graph_chunk_by_chunk_ukey.remove(chunk_ukey)
  }

  pub fn replace_module(
    &mut self,
    old_module_id: &ModuleIdentifier,
    new_module_id: &ModuleIdentifier,
  ) {
    if !self
      .chunk_graph_module_by_module_identifier
      .contains_key(new_module_id)
    {
      let new_chunk_graph_module = ChunkGraphModule::new();
      self
        .chunk_graph_module_by_module_identifier
        .insert(*new_module_id, new_chunk_graph_module);
    }

    let old_cgm = self.expect_chunk_graph_module(*old_module_id);
    // Using clone to avoid using mutable borrow and immutable borrow at the same time.
    for chunk in old_cgm.chunks.clone() {
      let cgc = self.expect_chunk_graph_chunk_mut(chunk);
      cgc.modules.remove(old_module_id);
      cgc.modules.insert(*new_module_id);
      let new_cgm = self.expect_chunk_graph_module_mut(*new_module_id);
      new_cgm.chunks.insert(chunk);
    }

    // shadowing the mut ref to avoid violating rustc borrow rules
    let old_cgm = self.expect_chunk_graph_module_mut(*old_module_id);
    old_cgm.chunks.clear();

    let Some(extras) = old_cgm.extras.take() else {
      return;
    };
    for &chunk in &extras.entry_in_chunks {
      let cgc = self.expect_chunk_graph_chunk_mut(chunk);
      if let Some(old) = cgc.entry_modules.get(old_module_id).copied() {
        let mut new_entry_modules = LinkedHashMap::default();
        for (m, cg) in cgc.entry_modules.iter() {
          if m == old_module_id {
            new_entry_modules.insert(*new_module_id, old);
          } else {
            new_entry_modules.insert(*m, *cg);
          }
        }
        cgc.entry_modules = new_entry_modules;
      }
    }

    for &chunk in &extras.runtime_in_chunks {
      let cgc = self.expect_chunk_graph_chunk_mut(chunk);
      // delete old module
      cgc.runtime_modules = std::mem::take(&mut cgc.runtime_modules)
        .into_iter()
        .filter(|id| old_module_id != id)
        .collect::<Vec<_>>();
      cgc.runtime_modules.push(*new_module_id);
    }

    let new_cgm = self.expect_chunk_graph_module_mut(*new_module_id);
    if let Some(current) = &mut new_cgm.extras {
      current.entry_in_chunks.extend(extras.entry_in_chunks);
      current.runtime_in_chunks.extend(extras.runtime_in_chunks);
    } else {
      new_cgm.extras = Some(extras);
    }
  }

  pub fn get_chunk_entry_modules(&self, chunk_ukey: &ChunkUkey) -> Vec<ModuleIdentifier> {
    let chunk_graph_chunk = self.expect_chunk_graph_chunk(chunk_ukey);

    chunk_graph_chunk.entry_modules.keys().copied().collect()
  }

  pub fn get_chunk_entry_modules_with_chunk_group_iterable(
    &self,
    chunk_ukey: &ChunkUkey,
  ) -> &IdentifierLinkedMap<ChunkGroupUkey> {
    let cgc = self.expect_chunk_graph_chunk(chunk_ukey);
    &cgc.entry_modules
  }

  pub fn expect_chunk_graph_chunk_mut(&mut self, chunk_ukey: ChunkUkey) -> &mut ChunkGraphChunk {
    self
      .chunk_graph_chunk_by_chunk_ukey
      .get_mut(&chunk_ukey)
      .expect("Chunk should be added before")
  }

  pub fn expect_chunk_graph_chunk(&self, chunk_ukey: &ChunkUkey) -> &ChunkGraphChunk {
    self
      .chunk_graph_chunk_by_chunk_ukey
      .get(chunk_ukey)
      .expect("Chunk should be added before")
  }

  pub fn connect_chunk_and_entry_module(
    &mut self,
    chunk: ChunkUkey,
    module_identifier: ModuleIdentifier,
    entrypoint: ChunkGroupUkey,
  ) {
    let chunk_graph_module = self
      .chunk_graph_module_by_module_identifier
      .entry(module_identifier)
      .or_default();
    chunk_graph_module
      .extras
      .get_or_insert_default()
      .entry_in_chunks
      .insert(chunk);

    let chunk_graph_chunk = self
      .chunk_graph_chunk_by_chunk_ukey
      .entry(chunk)
      .or_default();
    chunk_graph_chunk
      .entry_modules
      .insert(module_identifier, entrypoint);
  }

  pub fn disconnect_chunk_and_module(
    &mut self,
    chunk: &ChunkUkey,
    module_identifier: ModuleIdentifier,
  ) {
    let chunk_graph_module: &mut ChunkGraphModule =
      self.expect_chunk_graph_module_mut(module_identifier);
    chunk_graph_module.chunks.remove(chunk);

    let chunk_graph_chunk = self.expect_chunk_graph_chunk_mut(*chunk);
    chunk_graph_chunk.modules.remove(&module_identifier);

    if let Some(source_types_by_module) = &mut chunk_graph_chunk.source_types_by_module {
      source_types_by_module.remove(&module_identifier);
    }
  }

  pub fn connect_chunk_and_module(
    &mut self,
    chunk: ChunkUkey,
    module_identifier: ModuleIdentifier,
  ) {
    let chunk_graph_module = self
      .chunk_graph_module_by_module_identifier
      .entry(module_identifier)
      .or_default();
    chunk_graph_module.chunks.insert(chunk);

    let chunk_graph_chunk = self
      .chunk_graph_chunk_by_chunk_ukey
      .entry(chunk)
      .or_default();
    chunk_graph_chunk.modules.insert(module_identifier);
  }

  pub fn connect_chunk_and_runtime_module(
    &mut self,
    chunk: ChunkUkey,
    module_identifier: ModuleIdentifier,
  ) {
    self
      .chunk_graph_module_by_module_identifier
      .entry(module_identifier)
      .or_default();
    let cgm = self.expect_chunk_graph_module_mut(module_identifier);
    cgm
      .extras
      .get_or_insert_default()
      .runtime_in_chunks
      .insert(chunk);

    self
      .chunk_graph_chunk_by_chunk_ukey
      .entry(chunk)
      .or_default();
    let cgc = self.expect_chunk_graph_chunk_mut(chunk);
    if !cgc.runtime_modules.contains(&module_identifier) {
      cgc.runtime_modules.push(module_identifier);
    }
  }

  pub fn disconnect_chunk_and_runtime_module(
    &mut self,
    chunk: &ChunkUkey,
    module_identifier: &ModuleIdentifier,
  ) {
    let cgm = self
      .chunk_graph_module_by_module_identifier
      .get_mut(module_identifier);
    if let Some(cgm) = cgm
      && let Some(extras) = &mut cgm.extras
    {
      extras.runtime_in_chunks.remove(chunk);
      if extras.runtime_in_chunks.is_empty() && extras.entry_in_chunks.is_empty() {
        cgm.extras = None;
      }
    }

    let cgc = self.chunk_graph_chunk_by_chunk_ukey.get_mut(chunk);
    if let Some(cgc) = cgc {
      cgc.runtime_modules = cgc
        .runtime_modules
        .iter()
        .copied()
        .filter(|id| *id != *module_identifier)
        .collect::<Vec<_>>();
    }
  }

  pub fn disconnect_chunks_and_modules(
    &mut self,
    chunks: &[ChunkUkey],
    modules: &[ModuleIdentifier],
  ) {
    for chunk in chunks.iter() {
      let cgc = self.expect_chunk_graph_chunk_mut(*chunk);
      for module in modules.iter() {
        cgc.modules.remove(module);
        if let Some(source_types_by_module) = &mut cgc.source_types_by_module {
          source_types_by_module.remove(module);
        }
      }
    }
    for module in modules.iter() {
      let cgm = self.expect_chunk_graph_module_mut(*module);
      for chunk in chunks.iter() {
        cgm.chunks.remove(chunk);
      }
    }
  }

  pub fn connect_chunk_and_modules(&mut self, chunk: ChunkUkey, modules: &[ModuleIdentifier]) {
    for module in modules.iter() {
      let cgm = self.expect_chunk_graph_module_mut(*module);
      cgm.chunks.insert(chunk);
    }
    let cgc = self.expect_chunk_graph_chunk_mut(chunk);
    for module in modules.iter() {
      cgc.modules.insert(*module);
    }
  }

  /// Iterate over chunk modules, skipping identifiers missing from the module graph.
  pub fn get_chunk_modules<'graph, 'module>(
    &'graph self,
    chunk: &ChunkUkey,
    module_graph: &'module ModuleGraph,
  ) -> impl Iterator<Item = &'module ModuleRef> + use<'graph, 'module> {
    self
      .get_chunk_modules_identifier(chunk)
      .iter()
      .filter_map(move |id| module_graph.module_by_identifier(id))
  }

  /// Collect module references in one allocation for callers that need a snapshot
  /// or benefit from separating graph lookups from module processing.
  pub fn collect_chunk_modules<'module>(
    &self,
    chunk: &ChunkUkey,
    module_graph: &'module ModuleGraph,
  ) -> Vec<&'module ModuleRef> {
    let modules = self.get_chunk_modules(chunk, module_graph);
    let mut result = Vec::with_capacity(modules.size_hint().1.unwrap_or_default());
    result.extend(modules);
    result
  }

  /// Get all identifiers of chunk modules, including runtime modules
  pub fn get_chunk_modules_identifier(&self, chunk: &ChunkUkey) -> &IdentifierSet {
    let chunk_graph_chunk = self.expect_chunk_graph_chunk(chunk);
    &chunk_graph_chunk.modules
  }

  /// Get ordered identifiers of chunk modules, including runtime modules
  pub fn get_ordered_chunk_modules_identifier(&self, chunk: &ChunkUkey) -> Vec<ModuleIdentifier> {
    let chunk_graph_chunk = self.expect_chunk_graph_chunk(chunk);
    let mut modules: Vec<ModuleIdentifier> = chunk_graph_chunk.modules.iter().copied().collect();
    // SAFETY: module identifier is unique
    modules.sort_unstable_by_key(|m| m.as_str());
    modules
  }

  /// Get ordered modules of chunk, including runtime modules
  pub fn get_ordered_chunk_modules<'module>(
    &self,
    chunk: &ChunkUkey,
    module_graph: &'module ModuleGraph,
  ) -> Vec<&'module ModuleRef> {
    let mut modules = self.collect_chunk_modules(chunk, module_graph);
    // SAFETY: module identifier is unique
    modules.sort_unstable_by_key(|m| m.identifier().as_str());
    modules
  }

  /// Check if the chunk has a module with the given source type
  /// returning `false` if source type is `Runtime`
  pub fn has_chunk_module_by_source_type(
    &self,
    chunk: &ChunkUkey,
    source_type: SourceType,
    module_graph: &ModuleGraph,
  ) -> bool {
    let chunk_graph_chunk = self.expect_chunk_graph_chunk(chunk);
    let source_types = &chunk_graph_chunk.source_types_by_module;
    if source_type == SourceType::Runtime {
      return false;
    }

    chunk_graph_chunk.modules.iter().any(|mid| {
      if let Some(source_types) = source_types
        && let Some(module_source_types) = source_types.get(mid)
      {
        if module_source_types.contains(&source_type) {
          module_graph.module_by_identifier(mid).is_some()
        } else {
          false
        }
      } else {
        module_graph
          .module_by_identifier(mid)
          .is_some_and(|module| module.source_types(module_graph).contains(&source_type))
      }
    })
  }

  /// Get chunk modules by source type
  /// returning empty vector if source type is `Runtime`
  pub fn get_chunk_modules_by_source_type<'module>(
    &self,
    chunk: &ChunkUkey,
    source_type: SourceType,
    module_graph: &'module ModuleGraph,
  ) -> Vec<&'module dyn Module> {
    let chunk_graph_chunk = self.expect_chunk_graph_chunk(chunk);
    let source_types = &chunk_graph_chunk.source_types_by_module;

    if source_type == SourceType::Runtime {
      return vec![];
    }

    chunk_graph_chunk
      .modules
      .iter()
      .filter_map(|mid| {
        if let Some(source_types) = source_types
          && let Some(module_source_types) = source_types.get(mid)
        {
          if module_source_types.contains(&source_type) {
            module_graph.module_by_identifier(mid).map(|m| m.as_ref())
          } else {
            None
          }
        } else {
          let module = module_graph.module_by_identifier(mid)?;
          if module.source_types(module_graph).contains(&source_type) {
            Some(module.as_ref())
          } else {
            None
          }
        }
      })
      .collect::<Vec<_>>()
  }

  /// Get identifiers of chunk modules by source type
  /// returning empty vector if source type is `Runtime`
  pub fn get_chunk_modules_identifier_by_source_type(
    &self,
    chunk: &ChunkUkey,
    source_type: SourceType,
    module_graph: &ModuleGraph,
  ) -> Vec<ModuleIdentifier> {
    let chunk_graph_chunk = self.expect_chunk_graph_chunk(chunk);
    let source_types = &chunk_graph_chunk.source_types_by_module;

    if source_type == SourceType::Runtime {
      return vec![];
    }

    let mut identifiers = chunk_graph_chunk.modules.iter().filter_map(|mid| {
      if let Some(source_types) = source_types
        && let Some(module_source_types) = source_types.get(mid)
      {
        if module_source_types.contains(&source_type) {
          Some(*mid)
        } else {
          None
        }
      } else {
        let module = module_graph.module_by_identifier(mid)?;
        if module.source_types(module_graph).contains(&source_type) {
          Some(module.identifier())
        } else {
          None
        }
      }
    });

    // Most modules in a JavaScript chunk contribute to its content hash.
    // Avoid growing the buffer repeatedly, but keep empty results allocation-free.
    if source_type == SourceType::JavaScript {
      let Some(first) = identifiers.next() else {
        return vec![];
      };
      let mut modules = Vec::with_capacity(chunk_graph_chunk.modules.len());
      modules.push(first);
      modules.extend(identifiers);
      modules
    } else {
      identifiers.collect()
    }
  }

  pub fn get_number_of_chunk_modules(&self, chunk: &ChunkUkey) -> usize {
    let cgc = self.expect_chunk_graph_chunk(chunk);
    cgc.modules.len()
  }

  pub fn get_number_of_entry_modules(&self, chunk: &ChunkUkey) -> usize {
    let cgc = self.expect_chunk_graph_chunk(chunk);
    cgc.entry_modules.len()
  }

  pub fn has_chunk_full_hash_modules(
    &self,
    chunk: &ChunkUkey,
    runtime_modules: &IdentifierMap<Box<dyn RuntimeModule>>,
  ) -> bool {
    let cgc = self.expect_chunk_graph_chunk(chunk);
    for runtime_module in &cgc.runtime_modules {
      let runtime_module = runtime_modules
        .get(runtime_module)
        .expect("should have runtime_module");
      if runtime_module.full_hash() {
        return true;
      }
    }
    false
  }

  pub fn has_chunk_dependent_hash_modules(
    &self,
    chunk: &ChunkUkey,
    runtime_modules: &IdentifierMap<Box<dyn RuntimeModule>>,
  ) -> bool {
    let cgc = self.expect_chunk_graph_chunk(chunk);
    for runtime_module in &cgc.runtime_modules {
      let runtime_module = runtime_modules
        .get(runtime_module)
        .expect("should have runtime_module");
      if runtime_module.dependent_hash() {
        return true;
      }
    }
    false
  }

  pub fn set_chunk_runtime_requirements(
    compilation: &mut Compilation,
    chunk_ukey: ChunkUkey,
    runtime_requirements: RuntimeGlobals,
  ) {
    compilation
      .cgc_runtime_requirements_artifact
      .insert(chunk_ukey, runtime_requirements);
  }

  pub fn set_tree_runtime_requirements(
    compilation: &mut Compilation,
    chunk_ukey: ChunkUkey,
    runtime_requirements: RuntimeGlobals,
  ) {
    Self::set_chunk_runtime_requirements(compilation, chunk_ukey, runtime_requirements);
  }

  pub fn get_chunk_runtime_requirements<'a>(
    compilation: &'a Compilation,
    chunk_ukey: &ChunkUkey,
  ) -> &'a RuntimeGlobals {
    compilation
      .cgc_runtime_requirements_artifact
      .get(chunk_ukey)
      .unwrap_or_else(|| {
        let chunk = compilation
          .build_chunk_graph_artifact
          .chunk_by_ukey
          .expect_get(chunk_ukey);
        let cgc = compilation
          .build_chunk_graph_artifact
          .chunk_graph
          .expect_chunk_graph_chunk(chunk_ukey);
        panic!("Should have runtime requirements for chunk:\n{chunk:#?}\n{cgc:#?}")
      })
  }

  pub fn get_tree_runtime_requirements<'a>(
    compilation: &'a Compilation,
    chunk_ukey: &ChunkUkey,
  ) -> &'a RuntimeGlobals {
    Self::get_chunk_runtime_requirements(compilation, chunk_ukey)
  }

  pub fn get_chunk_runtime_modules_in_order<'a>(
    &self,
    chunk_ukey: &ChunkUkey,
    compilation: &'a Compilation,
  ) -> impl Iterator<Item = (&ModuleIdentifier, &'a dyn RuntimeModule)> {
    let cgc = self.expect_chunk_graph_chunk(chunk_ukey);
    cgc
      .runtime_modules
      .iter()
      .map(|identifier| {
        (
          identifier,
          &**compilation
            .runtime_modules
            .get(identifier)
            .expect("should have runtime module"),
        )
      })
      .sorted_unstable_by(|(a_id, a), (b_id, b)| {
        let s = a.stage().cmp(&b.stage());
        if s.is_ne() {
          return s;
        }
        a_id.cmp(b_id)
      })
  }

  pub fn get_chunk_runtime_modules_iterable(
    &self,
    chunk_ukey: &ChunkUkey,
  ) -> impl Iterator<Item = &ModuleIdentifier> {
    let cgc = self.expect_chunk_graph_chunk(chunk_ukey);
    cgc.runtime_modules.iter()
  }

  pub fn has_chunk_runtime_modules(&self, chunk_ukey: &ChunkUkey) -> bool {
    let cgc = self.expect_chunk_graph_chunk(chunk_ukey);
    !cgc.runtime_modules.is_empty()
  }

  pub fn get_chunk_condition_map<F: Fn(&ChunkUkey, &Compilation) -> bool>(
    &self,
    chunk_ukey: &ChunkUkey,
    compilation: &Compilation,
    filter: F,
  ) -> FxHashMap<String, bool> {
    let mut map = FxHashMap::default();

    let chunk = compilation
      .build_chunk_graph_artifact
      .chunk_by_ukey
      .expect_get(chunk_ukey);
    for c in chunk
      .get_all_referenced_chunks(&compilation.build_chunk_graph_artifact.chunk_group_by_ukey)
      .iter()
    {
      let chunk = compilation
        .build_chunk_graph_artifact
        .chunk_by_ukey
        .expect_get(c);
      map.insert(chunk.expect_id().to_string(), filter(c, compilation));
    }

    map
  }

  pub fn get_chunk_root_modules(
    &self,
    chunk: &ChunkUkey,
    module_graph: &ModuleGraph,
    module_graph_cache: &ModuleGraphCacheArtifact,
    side_effects_state_artifact: &SideEffectsStateArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
  ) -> Vec<ModuleIdentifier> {
    // Splitting a chunk can leave a sparse set. Scan its buckets just once
    // and reuse the compact buffer for both the fast path and the graph search.
    let mut modules = self
      .get_chunk_modules_identifier(chunk)
      .iter()
      .copied()
      .collect::<Vec<_>>();
    if modules.len() <= 1 {
      return modules;
    }

    let dependencies = ChunkRootDependencies {
      module_graph,
      module_graph_cache,
      side_effects_state_artifact,
      exports_info_artifact,
    };

    let mut origins = modules.iter().filter_map(|&id| {
      let mgm = module_graph.module_graph_module_by_identifier(&id)?;
      (!mgm.outgoing_connections().is_empty()).then_some((id, mgm))
    });
    match (origins.next(), origins.next()) {
      (Some((first, first_mgm)), Some((second, second_mgm))) => {
        modules = find_graph_roots(modules, |module, visit| {
          let mgm = if module == first {
            Some(first_mgm)
          } else if module == second {
            Some(second_mgm)
          } else {
            module_graph.module_graph_module_by_identifier(&module)
          };
          if let Some(mgm) = mgm {
            dependencies.visit(mgm, visit);
          }
        });
      }
      // Only the origin can reference another member. It remains a root
      // even when it references itself.
      (Some((origin, mgm)), None) => {
        let mut roots = None;
        let mut scan = true;
        dependencies.visit(mgm, &mut |target| {
          if target == origin || modules.len() == 1 {
            return;
          }

          // One scan avoids building a table for a single dependency. Keep
          // scanning only while a small chunk shrinks on every lookup.
          if scan {
            if let Some(index) = modules.iter().position(|&id| id == target) {
              modules.swap_remove(index);
              scan = modules.len() <= 64;
            } else {
              scan = false;
            }
            return;
          }

          let roots = roots.get_or_insert_with(|| {
            // Size for the remaining members, with room for misses on cross-chunk
            // edges. The original set may still own a much larger bucket array.
            let mut roots = HashTable::with_capacity(modules.len() + modules.len() / 2);
            for &id in &modules {
              // The chunk's module set already guarantees uniqueness.
              roots.insert_unique(
                id.precomputed_hash(),
                id,
                ModuleIdentifier::precomputed_hash,
              );
            }
            roots
          });
          if let Ok(entry) = roots.find_entry(target.precomputed_hash(), |&id| id == target) {
            entry.remove();
          }
        });
        if let Some(roots) = roots {
          modules.clear();
          modules.extend(roots);
        }
      }
      (None, _) => {}
    }

    modules.sort_unstable();

    modules
  }
  pub fn disconnect_chunk(
    &mut self,
    chunk: &mut Chunk,
    chunk_group_by_ukey: &mut ChunkGroupByUkey,
  ) {
    let chunk_ukey = &chunk.ukey();
    let cgc = self.expect_chunk_graph_chunk_mut(*chunk_ukey);
    let cgc_modules = std::mem::take(&mut cgc.modules);
    for module in cgc_modules {
      let cgm = self.expect_chunk_graph_module_mut(module);
      cgm.chunks.remove(chunk_ukey);
    }
    chunk.disconnect_from_groups(chunk_group_by_ukey)
  }

  pub fn has_chunk_entry_dependent_chunks(
    &self,
    chunk_ukey: &ChunkUkey,
    chunk_group_by_ukey: &ChunkGroupByUkey,
  ) -> bool {
    let cgc = self.expect_chunk_graph_chunk(chunk_ukey);
    for (_, chunk_group_ukey) in cgc.entry_modules.iter() {
      let chunk_group = chunk_group_by_ukey.expect_get(chunk_group_ukey);
      for c in chunk_group.chunks.iter() {
        if c != chunk_ukey {
          return true;
        }
      }
    }
    false
  }

  pub fn get_runtime_chunk_dependent_chunks_iterable(
    &self,
    chunk_ukey: &ChunkUkey,
    chunk_by_ukey: &ChunkByUkey,
    chunk_group_by_ukey: &ChunkGroupByUkey,
  ) -> impl Iterator<Item = ChunkUkey> {
    let mut set = FxIndexSet::default();
    let mut entrypoints = FxIndexSet::default();

    let chunk = chunk_by_ukey.expect_get(chunk_ukey);

    for chunk_group_key in chunk.get_sorted_groups_iter(chunk_group_by_ukey) {
      let chunk_group = chunk_group_by_ukey.expect_get(chunk_group_key);
      if chunk_group.kind.is_entrypoint() {
        let mut queue = VecDeque::new();
        queue.push_back(chunk_group);
        while let Some(current) = queue.pop_front() {
          entrypoints.insert(current.ukey);
          let mut has_children_entrypoint = false;
          for child in current.children_iterable() {
            let child_chunk_group = chunk_group_by_ukey.expect_get(child);
            if child_chunk_group.kind.is_entrypoint() {
              has_children_entrypoint = true;
              queue.push_back(child_chunk_group);
            }
          }

          if has_children_entrypoint {
            let entrypoint_chunk_ukey = current.get_entrypoint_chunk();
            let entrypoint_chunk = chunk_by_ukey.expect_get(&entrypoint_chunk_ukey);
            if entrypoint_chunk_ukey != *chunk_ukey
              && !entrypoint_chunk.has_runtime(chunk_group_by_ukey)
            {
              set.insert(entrypoint_chunk_ukey);
            }
          }
        }
      }
    }

    for entrypoint_ukey in entrypoints {
      let entrypoint = chunk_group_by_ukey.expect_get(&entrypoint_ukey);
      let entrypoint_chunk_ukey = entrypoint.get_entrypoint_chunk();
      let chunk_graph_chunk = self.expect_chunk_graph_chunk(&entrypoint_chunk_ukey);
      for chunk_group_ukey in chunk_graph_chunk.entry_modules.values() {
        let chunk_group = chunk_group_by_ukey.expect_get(chunk_group_ukey);
        for c in chunk_group.chunks.iter() {
          let chunk = chunk_by_ukey.expect_get(c);
          if c != chunk_ukey
            && c != &entrypoint_chunk_ukey
            && !chunk.has_runtime(chunk_group_by_ukey)
          {
            set.insert(*c);
          }
        }
      }
    }

    set.into_iter()
  }

  pub fn get_chunk_entry_dependent_chunks_iterable(
    &self,
    chunk_ukey: &ChunkUkey,
    chunk_by_ukey: &ChunkByUkey,
    chunk_group_by_ukey: &ChunkGroupByUkey,
  ) -> impl Iterator<Item = ChunkUkey> {
    let chunk = chunk_by_ukey.expect_get(chunk_ukey);
    let mut set = FxIndexSet::default();
    for chunk_group_ukey in chunk.get_sorted_groups_iter(chunk_group_by_ukey) {
      let chunk_group = chunk_group_by_ukey.expect_get(chunk_group_ukey);
      if chunk_group.kind.is_entrypoint() {
        let entry_point_chunk = chunk_group.get_entrypoint_chunk();
        let cgc = self.expect_chunk_graph_chunk(&entry_point_chunk);
        for (_, chunk_group_ukey) in cgc.entry_modules.iter() {
          let chunk_group = chunk_group_by_ukey.expect_get(chunk_group_ukey);
          for c in chunk_group.chunks.iter() {
            let chunk = chunk_by_ukey.expect_get(c);
            if c != chunk_ukey && c != &entry_point_chunk && !chunk.has_runtime(chunk_group_by_ukey)
            {
              set.insert(*c);
            }
          }
        }
      }
    }
    set.into_iter()
  }

  pub fn disconnect_chunk_and_entry_module(
    &mut self,
    chunk: &ChunkUkey,
    module_identifier: ModuleIdentifier,
  ) {
    let chunk_graph_module = self.expect_chunk_graph_module_mut(module_identifier);
    chunk_graph_module.chunks.remove(chunk);

    let chunk_graph_chunk = self.expect_chunk_graph_chunk_mut(*chunk);
    chunk_graph_chunk.entry_modules.remove(&module_identifier);

    if let Some(source_types_by_module) = &mut chunk_graph_chunk.source_types_by_module {
      source_types_by_module.remove(&module_identifier);
    }
  }

  pub fn can_chunks_be_integrated(
    &self,
    chunk_a_ukey: &ChunkUkey,
    chunk_b_ukey: &ChunkUkey,
    chunk_by_ukey: &ChunkByUkey,
    chunk_group_by_ukey: &ChunkGroupByUkey,
  ) -> bool {
    let chunk_a = chunk_by_ukey.expect_get(chunk_a_ukey);
    let chunk_b = chunk_by_ukey.expect_get(chunk_b_ukey);
    if chunk_a.prevent_integration() || chunk_b.prevent_integration() {
      return false;
    }

    let has_runtime_a = chunk_a.has_runtime(chunk_group_by_ukey);
    let has_runtime_b = chunk_b.has_runtime(chunk_group_by_ukey);

    // true, if a is always a parent of b
    let is_available_chunk = |a: &Chunk, b: &Chunk| {
      let mut queue = b
        .groups()
        .iter()
        .copied()
        .collect::<FxIndexSet<ChunkGroupUkey>>();
      let mut index: usize = 0;
      while index < queue.len() {
        let chunk_group_ukey = queue[index];
        index += 1;

        if a.is_in_group(&chunk_group_ukey) {
          continue;
        }
        let chunk_group = chunk_group_by_ukey.expect_get(&chunk_group_ukey);
        if chunk_group.is_initial() {
          return false;
        }
        for parent in chunk_group.parents_iterable() {
          queue.insert(*parent);
        }
      }
      true
    };

    if has_runtime_a != has_runtime_b {
      if has_runtime_a {
        return is_available_chunk(chunk_a, chunk_b);
      } else if has_runtime_b {
        return is_available_chunk(chunk_b, chunk_a);
      } else {
        return false;
      }
    }

    !(self.get_number_of_entry_modules(&chunk_a.ukey()) > 0
      || self.get_number_of_entry_modules(&chunk_b.ukey()) > 0)
  }

  pub fn get_chunk_size(
    &self,
    chunk_ukey: &ChunkUkey,
    options: &ChunkSizeOptions,
    chunk_by_ukey: &ChunkByUkey,
    chunk_group_by_ukey: &ChunkGroupByUkey,
    module_graph: &ModuleGraph,
    compilation: &Compilation,
  ) -> f64 {
    let modules = self.get_chunk_modules(chunk_ukey, module_graph);
    let modules_size = get_modules_size(modules, compilation);
    let chunk_overhead = options.chunk_overhead.unwrap_or(10000f64);
    let entry_chunk_multiplicator = options.entry_chunk_multiplicator.unwrap_or(10f64);
    let chunk = chunk_by_ukey.expect_get(chunk_ukey);
    chunk_overhead
      + modules_size
        * (if chunk.can_be_initial(chunk_group_by_ukey) {
          entry_chunk_multiplicator
        } else {
          1f64
        })
  }

  #[allow(clippy::too_many_arguments)]
  pub fn get_integrated_chunks_size(
    &self,
    chunk_a_ukey: &ChunkUkey,
    chunk_b_ukey: &ChunkUkey,
    options: &ChunkSizeOptions,
    chunk_by_ukey: &ChunkByUkey,
    chunk_group_by_ukey: &ChunkGroupByUkey,
    module_graph: &ModuleGraph,
    compilation: &Compilation,
  ) -> f64 {
    let cgc_a = self.expect_chunk_graph_chunk(chunk_a_ukey);
    let cgc_b = self.expect_chunk_graph_chunk(chunk_b_ukey);
    let modules = cgc_a
      .modules
      .iter()
      .chain(&cgc_b.modules)
      .filter_map(|id| module_graph.module_by_identifier(id));
    let modules_size = get_modules_size(modules, compilation);
    let chunk_overhead = options.chunk_overhead.unwrap_or(10000f64);
    let entry_chunk_multiplicator = options.entry_chunk_multiplicator.unwrap_or(10f64);

    let chunk_a = chunk_by_ukey.expect_get(chunk_a_ukey);
    let chunk_b = chunk_by_ukey.expect_get(chunk_b_ukey);

    chunk_overhead
      + modules_size
        * (if chunk_a.can_be_initial(chunk_group_by_ukey)
          || chunk_b.can_be_initial(chunk_group_by_ukey)
        {
          entry_chunk_multiplicator
        } else {
          1f64
        })
  }

  pub fn integrate_chunks(
    &mut self,
    a: &ChunkUkey,
    b: &ChunkUkey,
    chunk_by_ukey: &mut ChunkByUkey,
    chunk_group_by_ukey: &mut ChunkGroupByUkey,
    named_chunks: &mut FxHashMap<String, ChunkUkey>,
    module_graph: &ModuleGraph,
  ) {
    let chunk_b = chunk_by_ukey.expect_get(b).clone();
    let chunk_a = chunk_by_ukey.expect_get_mut(a);

    for chunk in named_chunks.values_mut() {
      if chunk == b {
        *chunk = *a;
      }
    }

    // Decide for one name (deterministic)
    if let (Some(chunk_a_name), Some(chunk_b_name)) = (chunk_a.name(), chunk_b.name()) {
      if (self.get_number_of_entry_modules(a) > 0) == (self.get_number_of_entry_modules(b) > 0) {
        // When both chunks have entry modules or none have one, use
        // shortest name
        let new_name = if chunk_a_name.len() != chunk_b_name.len() {
          if chunk_a_name.len() < chunk_b_name.len() {
            chunk_a_name
          } else {
            chunk_b_name
          }
        } else if chunk_a_name < chunk_b_name {
          chunk_a_name
        } else {
          chunk_b_name
        };
        chunk_a.set_name(Some(new_name.to_string()));
      } else if self.get_number_of_entry_modules(b) > 0 {
        // Pick the name of the chunk with the entry module
        chunk_a.set_name(chunk_b.name().map(ToOwned::to_owned));
      }
    } else if let Some(chunk_b_name) = chunk_b.name() {
      chunk_a.set_name(Some(chunk_b_name.to_string()));
    }

    // Merge id name hints
    for hint in chunk_b.id_name_hints() {
      chunk_a.add_id_name_hints(hint.clone());
    }

    // Merge runtime
    chunk_a.set_runtime(chunk_a.runtime().union(chunk_b.runtime()));

    // Collect first because disconnect_chunk_and_module mutates the chunk's module set.
    for module in self.collect_chunk_modules(b, module_graph) {
      self.disconnect_chunk_and_module(b, module.identifier());
      self.connect_chunk_and_module(*a, module.identifier());
    }

    let chunk_entry_modules_with_chunk_group_iterable = self
      .get_chunk_entry_modules_with_chunk_group_iterable(b)
      .clone();
    for (module, chunk_group) in chunk_entry_modules_with_chunk_group_iterable {
      self.disconnect_chunk_and_entry_module(b, module);
      self.connect_chunk_and_entry_module(*a, module, chunk_group);
    }

    let mut remove_group_ukeys = vec![];
    for &chunk_group_ukey in chunk_b.groups() {
      let chunk_group = chunk_group_by_ukey.expect_get_mut(&chunk_group_ukey);
      chunk_group.replace_chunk(b, a);
      chunk_a.add_group(chunk_group_ukey);
      remove_group_ukeys.push(chunk_group_ukey);
    }

    let chunk_b = chunk_by_ukey.expect_get_mut(b);
    for group_ukey in remove_group_ukeys {
      chunk_b.remove_group(&group_ukey);
    }
  }

  pub fn set_runtime_id(&mut self, runtime: String, id: Option<String>) {
    self.runtime_ids.insert(runtime, id);
  }

  pub fn get_runtime_id(&self, runtime: &str) -> Option<String> {
    self.runtime_ids.get(runtime).and_then(|v| v.to_owned())
  }

  pub fn set_chunk_modules_source_types(
    &mut self,
    chunk: &ChunkUkey,
    module: ModuleIdentifier,
    source_types: FxHashSet<SourceType>,
  ) {
    let cgc = self
      .chunk_graph_chunk_by_chunk_ukey
      .get_mut(chunk)
      .expect("should have cgc");

    if let Some(source_types_by_module) = &mut cgc.source_types_by_module {
      source_types_by_module.insert(module, source_types);
    } else {
      let mut map = IdentifierMap::default();
      map.insert(module, source_types);
      cgc.source_types_by_module = Some(map);
    }
  }

  /// Returns only the per-chunk override, without consulting the module graph.
  pub fn get_chunk_module_source_types_override(
    &self,
    chunk: &ChunkUkey,
    module: ModuleIdentifier,
  ) -> Option<&FxHashSet<SourceType>> {
    self
      .chunk_graph_chunk_by_chunk_ukey
      .get(chunk)?
      .source_types_by_module
      .as_ref()?
      .get(&module)
  }

  pub fn get_chunk_module_source_types(
    &self,
    chunk: &ChunkUkey,
    module: &ModuleRef,
    module_graph: &ModuleGraph,
  ) -> FxHashSet<SourceType> {
    self
      .get_chunk_module_source_types_override(chunk, module.identifier())
      .cloned()
      .unwrap_or_else(|| module.source_types(module_graph).iter().copied().collect())
  }
}

#[cfg(test)]
mod tests {
  use super::ChunkId;

  #[test]
  fn chunk_id_serialize_matches_runtime_numeric_rules() {
    assert_eq!(simd_json::to_string(&ChunkId::from("903")).unwrap(), "903");
    assert_eq!(
      simd_json::to_string(&ChunkId::from("01")).unwrap(),
      "\"01\""
    );
    assert_eq!(
      simd_json::to_string(&ChunkId::from("main")).unwrap(),
      "\"main\""
    );
    assert_eq!(
      simd_json::to_string(&ChunkId::from("4294967295")).unwrap(),
      "4294967295"
    );
    assert_eq!(
      simd_json::to_string(&ChunkId::from("4294967296")).unwrap(),
      "\"4294967296\""
    );
    assert_eq!(
      simd_json::to_string(&vec![ChunkId::from("01"), ChunkId::from("903")]).unwrap(),
      "[\"01\",903]"
    );
  }
}
