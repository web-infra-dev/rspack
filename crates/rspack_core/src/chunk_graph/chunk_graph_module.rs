//!  There are methods whose verb is `ChunkGraphModule`

use std::{
  fmt,
  hash::{BuildHasherDefault, Hasher},
};

use rspack_cacheable::{cacheable, with::AsPreset};
use rspack_collections::{IdentifierHasher, IdentifierSet, SsoHashSet};
use rspack_hash::{RspackHashDigest, RspackHasher};
use rspack_util::ext::DynHash;
use rustc_hash::{FxHashSet, FxHasher};
use serde::{Serialize, Serializer};
use smallvec::SmallVec;
use ustr::Ustr;

use crate::{
  AsyncDependenciesBlockId, ChunkByUkey, ChunkGraph, ChunkGroup, ChunkGroupByUkey, ChunkGroupUkey,
  ChunkUkey, Compilation, ExternalModule, Module, ModuleGraph, ModuleIdentifier, ModuleIdsArtifact,
  RuntimeGlobals, RuntimeSpec, RuntimeSpecMap, RuntimeSpecSet,
};

pub type ModuleIdMap<V> =
  std::collections::HashMap<ModuleId, V, BuildHasherDefault<IdentifierHasher>>;
pub type ModuleIdSet = std::collections::HashSet<ModuleId, BuildHasherDefault<IdentifierHasher>>;

#[cacheable]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ModuleId(#[cacheable(with=AsPreset)] Ustr);

impl From<String> for ModuleId {
  fn from(s: String) -> Self {
    Self(s.into())
  }
}

impl From<&str> for ModuleId {
  fn from(s: &str) -> Self {
    Self(s.into())
  }
}

impl From<u32> for ModuleId {
  fn from(n: u32) -> Self {
    Self(n.to_string().into())
  }
}

impl fmt::Display for ModuleId {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "{}", self.0)
  }
}

impl Serialize for ModuleId {
  fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
  where
    S: Serializer,
  {
    if let Some(n) = self.as_number() {
      serializer.serialize_u32(n)
    } else {
      serializer.serialize_str(self.as_str())
    }
  }
}

impl ModuleId {
  /// Render a module ID as a JavaScript number or a quoted JSON string.
  pub fn to_json(&self) -> String {
    if self.as_number().is_some() {
      return self.as_str().to_owned();
    }
    let mut json = Vec::with_capacity(self.as_str().len() + 2);
    simd_json::to_writer(&mut json, self.as_str()).expect("should serialize module id");
    // SAFETY: `json` was empty and `simd_json` only wrote a valid UTF-8 JSON string.
    unsafe { String::from_utf8_unchecked(json) }
  }

  pub fn as_number(&self) -> Option<u32> {
    rspack_util::numeric_id_value(self.0.as_str())
  }

  pub fn as_str(&self) -> &str {
    self.0.as_str()
  }

  pub fn precomputed_hash(&self) -> u64 {
    self.0.precomputed_hash()
  }
}

impl rspack_hash::RspackHash for ModuleId {
  fn hash(&self, state: &mut RspackHasher) {
    self.as_str().hash(state);
  }
}

/// Only entry and runtime modules need these reverse links. A cloned chunk
/// graph owns independent sets so it can update its connections separately.
#[derive(Debug, Clone, Default)]
pub(super) struct ChunkGraphModuleExtras {
  pub(super) entry_in_chunks: FxHashSet<ChunkUkey>,
  pub(super) runtime_in_chunks: FxHashSet<ChunkUkey>,
}

#[derive(Debug, Clone, Default)]
pub struct ChunkGraphModule {
  pub chunks: SsoHashSet<ChunkUkey>,
  pub(super) extras: Option<Box<ChunkGraphModuleExtras>>,
}

impl ChunkGraphModule {
  pub fn new() -> Self {
    Self::default()
  }
}

impl ChunkGraph {
  pub(crate) fn reserve_modules(&mut self, total: usize) {
    let additional = total.saturating_sub(self.chunk_graph_module_by_module_identifier.len());
    self
      .chunk_graph_module_by_module_identifier
      .reserve(additional);
  }

  pub fn modules(&self) -> IdentifierSet {
    self
      .chunk_graph_module_by_module_identifier
      .keys()
      .copied()
      .collect()
  }

  pub fn add_module(&mut self, module_identifier: ModuleIdentifier) {
    self
      .chunk_graph_module_by_module_identifier
      .entry(module_identifier)
      .or_default();
  }

  pub fn remove_module(&mut self, module_identifier: ModuleIdentifier) {
    let Some(cgm) = self
      .chunk_graph_module_by_module_identifier
      .remove(&module_identifier)
    else {
      // already removed
      return;
    };

    for chunk in cgm.chunks {
      let chunk_graph_chunk = self.expect_chunk_graph_chunk_mut(chunk);
      chunk_graph_chunk.modules.remove(&module_identifier);
      chunk_graph_chunk.entry_modules.remove(&module_identifier);
    }
  }

  pub fn is_module_in_chunk(
    &self,
    module_identifier: &ModuleIdentifier,
    chunk_ukey: ChunkUkey,
  ) -> bool {
    let chunk_graph_chunk = self.expect_chunk_graph_chunk(&chunk_ukey);
    chunk_graph_chunk.modules.contains(module_identifier)
  }

  pub(crate) fn expect_chunk_graph_module_mut(
    &mut self,
    module_identifier: ModuleIdentifier,
  ) -> &mut ChunkGraphModule {
    self
      .chunk_graph_module_by_module_identifier
      .get_mut(&module_identifier)
      .unwrap_or_else(|| panic!("Module({module_identifier}) should be added before using"))
  }

  pub(crate) fn expect_chunk_graph_module(
    &self,
    module_identifier: ModuleIdentifier,
  ) -> &ChunkGraphModule {
    self
      .chunk_graph_module_by_module_identifier
      .get(&module_identifier)
      .unwrap_or_else(|| panic!("Module({module_identifier}) should be added before using"))
  }

  /// Returns a reference to the `ChunkGraphModule` associated with the given `module_identifier`, if it exists.
  pub(crate) fn get_chunk_graph_module(
    &self,
    module_identifier: ModuleIdentifier,
  ) -> Option<&ChunkGraphModule> {
    self
      .chunk_graph_module_by_module_identifier
      .get(&module_identifier)
  }

  pub(crate) fn get_chunk_graph_module_mut(
    &mut self,
    module_identifier: ModuleIdentifier,
  ) -> Option<&mut ChunkGraphModule> {
    self
      .chunk_graph_module_by_module_identifier
      .get_mut(&module_identifier)
  }

  #[inline]
  pub fn get_module_chunks(&self, module_identifier: ModuleIdentifier) -> &SsoHashSet<ChunkUkey> {
    let chunk_graph_module = self
      .chunk_graph_module_by_module_identifier
      .get(&module_identifier)
      .unwrap_or_else(|| panic!("Module({module_identifier}) should be added before using"));
    &chunk_graph_module.chunks
  }

  /// Returns the number of chunks that the specified module is part of.
  #[inline]
  pub fn get_number_of_module_chunks(&self, module_identifier: ModuleIdentifier) -> usize {
    self
      .get_chunk_graph_module(module_identifier)
      .map_or(0, |cgm| cgm.chunks.len())
  }

  pub fn set_module_runtime_requirements(
    compilation: &mut Compilation,
    module_identifier: ModuleIdentifier,
    map: RuntimeSpecMap<RuntimeGlobals>,
  ) {
    compilation
      .cgm_runtime_requirements_artifact
      .set_runtime_requirements(module_identifier, map);
  }

  pub fn get_module_runtime_requirements<'c>(
    compilation: &'c Compilation,
    module_identifier: ModuleIdentifier,
    runtime: &RuntimeSpec,
  ) -> Option<&'c RuntimeGlobals> {
    compilation
      .cgm_runtime_requirements_artifact
      .get(&module_identifier, runtime)
  }

  pub fn get_module_runtimes(
    &self,
    module_identifier: ModuleIdentifier,
    chunk_by_ukey: &ChunkByUkey,
  ) -> RuntimeSpecSet {
    let cgm = self.expect_chunk_graph_module(module_identifier);
    let mut runtimes = RuntimeSpecSet::default();
    for chunk_ukey in cgm.chunks.iter() {
      let chunk = chunk_by_ukey.expect_get(chunk_ukey);
      runtimes.set(chunk.runtime().clone());
    }
    runtimes
  }

  pub fn get_module_runtimes_iter<'a>(
    &self,
    module_identifier: ModuleIdentifier,
    chunk_by_ukey: &'a ChunkByUkey,
  ) -> impl Iterator<Item = &'a RuntimeSpec> + use<'a, '_> {
    let cgm = self.expect_chunk_graph_module(module_identifier);
    cgm.chunks.iter().map(|chunk_ukey| {
      let chunk = chunk_by_ukey.expect_get(chunk_ukey);
      chunk.runtime()
    })
  }

  pub fn get_module_id(
    module_ids: &ModuleIdsArtifact,
    module_identifier: ModuleIdentifier,
  ) -> Option<&ModuleId> {
    module_ids.get(&module_identifier)
  }

  pub fn set_module_id(
    module_ids: &mut ModuleIdsArtifact,
    module_identifier: ModuleIdentifier,
    id: ModuleId,
  ) -> bool {
    if let Some(old_id) = module_ids.insert(module_identifier, id.clone()) {
      old_id != id
    } else {
      true
    }
  }

  pub fn get_block_chunk_group<'a>(
    &self,
    block: &AsyncDependenciesBlockId,
    chunk_group_by_ukey: &'a ChunkGroupByUkey,
  ) -> Option<&'a ChunkGroup> {
    self
      .block_to_chunk_group_ukey
      .get(block)
      .and_then(|ukey| chunk_group_by_ukey.get(ukey))
  }

  pub fn connect_block_and_chunk_group(
    &mut self,
    block: AsyncDependenciesBlockId,
    chunk_group: ChunkGroupUkey,
  ) {
    self.block_to_chunk_group_ukey.insert(block, chunk_group);
  }

  pub fn get_module_hash<'c>(
    compilation: &'c Compilation,
    module_identifier: ModuleIdentifier,
    runtime: &RuntimeSpec,
  ) -> Option<&'c RspackHashDigest> {
    compilation
      .cgm_hash_artifact
      .get(&module_identifier, runtime)
  }

  pub fn set_module_hashes(
    compilation: &mut Compilation,
    module_identifier: ModuleIdentifier,
    hashes: RuntimeSpecMap<RspackHashDigest>,
  ) -> bool {
    compilation
      .cgm_hash_artifact
      .set_hashes(module_identifier, hashes)
  }

  pub fn try_get_module_chunks(
    &self,
    module_identifier: &ModuleIdentifier,
  ) -> Option<&SsoHashSet<ChunkUkey>> {
    self
      .chunk_graph_module_by_module_identifier
      .get(module_identifier)
      .map(|cgm| &cgm.chunks)
  }

  pub fn get_module_graph_hash(
    &self,
    module: &dyn Module,
    compilation: &Compilation,
    runtime: Option<&RuntimeSpec>,
  ) -> u64 {
    use std::hash::Hash;

    let mut hasher = FxHasher::default();
    let strict = module.get_strict_esm_module();
    let mg = compilation.get_module_graph();
    let mg_cache = &compilation.module_graph_cache_artifact;
    let side_effects_state_artifact = &compilation
      .build_module_graph_artifact
      .side_effects_state_artifact;
    self
      .get_module_graph_hash_without_connections(module, compilation, runtime)
      .hash(&mut hasher);

    let root = module.identifier();
    let mut singletons = None;
    let mut hash_modules = SmallVec::<[ModuleIdentifier; 8]>::new();
    let mut visited_modules: Option<IdentifierSet> = None;

    mg.get_ordered_outgoing_connections(&root)
      .for_each(|connection| {
        let module_identifier = connection.module_identifier();
        let visited = match &visited_modules {
          Some(set) => set.contains(module_identifier),
          None => hash_modules.contains(module_identifier),
        };
        if *module_identifier == root || visited {
          return;
        }
        let active_state = connection.active_state(
          mg,
          runtime,
          mg_cache,
          side_effects_state_artifact,
          &compilation.exports_info_artifact,
        );
        let is_commonjs_external = mg
          .module_by_identifier(module_identifier)
          .and_then(|module| module.downcast_ref::<ExternalModule>())
          .is_some_and(|external| {
            crate::CommonJsExternalRequireKind::from_external_type(external.resolve_external_type())
              .is_some()
          });
        if active_state.is_false() && !is_commonjs_external {
          return;
        }
        // Direct CommonJS external templates still read the request/type
        // after the placement connection is cut out. Such modules may
        // have no chunk module id, so also hash their semantic identity.
        if is_commonjs_external {
          module_identifier.hash(&mut hasher);
        }
        // Reuse the ordered list for short scans. Index it once it spills so
        // large barrels don't scan all previous targets for every connection.
        hash_modules.push(*module_identifier);
        if let Some(set) = &mut visited_modules {
          set.insert(*module_identifier);
        } else if hash_modules.spilled() {
          visited_modules = Some(hash_modules.iter().copied().collect());
        }
        // The state above already covers the only runtime we would hash.
        if let Some(runtime) = runtime.filter(|r| r.len() != 1) {
          let singletons = singletons.get_or_insert_with(|| {
            runtime
              .sorted_ids(&compilation.runtime_names)
              .map(RuntimeSpec::from_id)
              .collect::<Vec<_>>()
          });
          for single in singletons.iter() {
            connection
              .active_state(
                mg,
                Some(single),
                mg_cache,
                side_effects_state_artifact,
                &compilation.exports_info_artifact,
              )
              .hash(&mut hasher);
          }
        } else {
          active_state.hash(&mut hasher);
        }
      });

    for module_identifier in &hash_modules {
      let module = mg
        .module_by_identifier(module_identifier)
        .expect("should have module")
        .as_ref();
      module
        .get_exports_type(
          mg,
          &compilation.module_graph_cache_artifact,
          &compilation.exports_info_artifact,
          strict,
        )
        .hash(&mut hasher);
      self
        .get_module_graph_hash_without_connections(module, compilation, runtime)
        .hash(&mut hasher);
    }

    hasher.finish()
  }

  fn get_module_graph_hash_without_connections(
    &self,
    module: &dyn Module,
    compilation: &Compilation,
    runtime: Option<&RuntimeSpec>,
  ) -> u64 {
    let mg = compilation.get_module_graph();
    compilation
      .module_graph_cache_artifact
      .cached_module_graph_hash(
        (module.identifier(), runtime.map(|r| r.bits().clone())),
        || {
          let mut hasher = FxHasher::default();
          let module_identifier = module.identifier();

          Self::get_module_id(&compilation.module_ids_artifact, module_identifier)
            .dyn_hash(&mut hasher);
          module.source_types(mg).dyn_hash(&mut hasher);
          ModuleGraph::is_async(&compilation.async_modules_artifact, &module_identifier)
            .dyn_hash(&mut hasher);

          let exports_info = compilation
            .exports_info_artifact
            .get_exports_info_data(&module_identifier);
          exports_info.update_hash(&compilation.exports_info_artifact, &mut hasher, runtime);
          hasher.finish()
        },
      )
  }
}
