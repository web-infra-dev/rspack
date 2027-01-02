#![feature(unique_rc_arc)]

use std::{fmt, sync::Arc};

#[cfg(allocative)]
pub use rspack_util::rspack_allocative;
mod artifacts;
mod binding;
mod compilation;
mod transient_cache;

mod exports;
mod extras;
mod value_cache_versions;
pub use artifacts::*;
pub use binding::*;
pub use cache::{
  Cache, CacheCounters, CacheFacade, CacheInfo, CacheRecord, CacheValue, CompilerCache, Etag,
  FileSystemInfo, ItemCacheFacade, LoaderCache, MultiItemCache, Snapshot, SnapshotValidationResult,
  create_cache,
};
pub use compilation::{
  build_module_graph::{
    ExecuteModuleId, ExecuteModuleResult, ForwardId, LazyRole, ModuleExecutorHandle,
  },
  *,
};
pub use exports::*;
pub use extras::*;
pub use transient_cache::*;
pub use value_cache_versions::ValueCacheVersions;
mod concatenation_backend;
mod dependencies_block;
pub use concatenation_backend::*;
pub mod diagnostics;
pub mod incremental;
pub use dependencies_block::{
  AsyncDependenciesBlock, AsyncDependenciesBlockId, AsyncDependenciesBlockIdMap,
  AsyncDependenciesBlockIdSet, AsyncDependenciesBlockIds, AsyncDependenciesBlockIndex,
  AsyncDependenciesBlockRef, DependenciesBlock, DependenciesBlockData, DependencyIds,
};
mod fake_namespace_object;
pub use fake_namespace_object::*;
mod runtime_template;
pub use runtime_template::*;
use rustc_hash::FxHashMap;
pub mod external_module;
pub use external_module::*;
mod logger;
pub use logger::*;
pub mod cache;
mod normal_module;
mod raw_module;
pub use raw_module::*;
pub mod module;
pub mod parser_and_generator;
pub use concatenated_module::*;
pub use module::*;
pub use parser_and_generator::*;
mod runtime_globals;
pub use normal_module::*;
pub use runtime_globals::{
  MODULE_GLOBALS, REQUIRE_SCOPE_GLOBALS, RuntimeGlobals, RuntimeVariable, runtime_variable_name,
};
mod runtime_module_source;
pub use runtime_module_source::render_runtime_module_source;
mod plugin;
pub use plugin::*;
mod context_module;
pub use context_module::*;
mod context_module_factory;
pub use context_module_factory::*;
mod glob_utils;
pub(crate) use glob_utils::walk_dir;
pub use glob_utils::*;
mod init_fragment;
pub use init_fragment::*;
mod module_factory;
pub use module_factory::*;
mod normal_module_factory;
pub use normal_module_factory::*;
mod request;
pub use request::{
  InlineLoader, InlineRequest, MatchResource, Request, RequestTarget, RequestTargetWithSuffix,
  RequestUri, ResourceRequest, RuleLoaderMode,
};
mod ignore_error_module_factory;
pub use ignore_error_module_factory::*;
mod self_module_factory;
pub use self_module_factory::*;
mod self_module;
pub use self_module::*;
mod compiler;
pub use compiler::*;
mod options;
pub use options::*;
mod module_graph;
pub use module_graph::*;
mod chunk;
pub use chunk::*;
mod dependency;
pub use dependency::*;
mod utils;
use ustr::Ustr;
pub use utils::*;
mod chunk_graph;
pub use chunk_graph::*;
mod runtime;
mod runtime_module;
mod runtime_module_bridge;
pub use runtime::*;
pub use runtime_module::*;
pub use runtime_module_bridge::RuntimeModuleSourceKind;
mod entrypoint;
pub use entrypoint::*;
mod loader;
pub use loader::*;
// mod external;
// pub use external::*;
mod chunk_group;
pub use chunk_group::*;
mod ukey;
pub use ukey::*;
pub mod resolver;
pub use resolver::*;
pub use rspack_location::{
  DependencyLocation, RealDependencyLocation, SourcePosition, SyntheticDependencyLocation,
};
pub mod concatenated_module;
pub mod reserved_names;
pub use inventory;
use rspack_cacheable::{cacheable, with::AsPreset};
use rspack_hash::{RspackHash, RspackHasher};
pub use rspack_loader_runner::{
  AdditionalData, BUILTIN_LOADER_PREFIX, DataUriResource, FileResource, HttpUriResource, ParseMeta,
  RawResource, ResourceData, ResourceKind, ResourceParsedData, Scheme, get_scheme, parse_resource,
};
pub use rspack_macros::{impl_runtime_module, impl_source_map_config};
pub use rspack_sources;

#[cfg(debug_assertions)]
pub mod debug_info;

#[cacheable]
#[derive(
  Default, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, rspack_macros::StringEnum,
)]
#[string_enum(rename_all = "kebab-case")]
pub enum SourceType {
  #[string_enum(rename = "javascript")]
  JavaScript,
  Css,
  AssetUrl,
  Wasm,
  Asset,
  Expose,
  Remote,
  ShareInit,
  ConsumeShared,
  ShareContainerShared,
  #[string_enum(fallback)]
  Custom(#[cacheable(with=AsPreset)] Ustr),
  #[default]
  Unknown,
  CssImport,
  Runtime,
}

pub static NO_SOURCE_TYPE_LIST: &[SourceType; 0] = &[];

impl std::fmt::Display for SourceType {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(self.as_str())
  }
}

impl RspackHash for SourceType {
  fn hash(&self, state: &mut RspackHasher) {
    self.as_str().hash(state);
  }
}

impl From<&ModuleType> for SourceType {
  fn from(value: &ModuleType) -> Self {
    match value {
      ModuleType::JsAuto | ModuleType::JsEsm | ModuleType::JsDynamic => Self::JavaScript,
      ModuleType::Css | ModuleType::CssModule | ModuleType::CssAuto | ModuleType::CssGlobal => {
        Self::Css
      }
      ModuleType::WasmSync | ModuleType::WasmAsync => Self::Wasm,
      ModuleType::Asset | ModuleType::AssetInline | ModuleType::AssetResource => Self::Asset,
      ModuleType::ConsumeShared => Self::ConsumeShared,
      ModuleType::ShareContainerShared => Self::ShareContainerShared,
      _ => Self::Unknown,
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModuleType {
  Json,
  Css,
  CssModule,
  CssAuto,
  CssGlobal,
  JsAuto,
  JsDynamic,
  JsEsm,
  WasmSync,
  WasmAsync,
  AssetInline,
  AssetResource,
  AssetSource,
  AssetBytes,
  Asset,
  Runtime,
  Remote,
  Fallback,
  ProvideShared,
  ConsumeShared,
  ShareContainerShared,
  SelfReference,
  Custom(Ustr),
}

impl ModuleType {
  pub fn is_js_like(&self) -> bool {
    matches!(
      self,
      ModuleType::JsAuto | ModuleType::JsEsm | ModuleType::JsDynamic
    )
  }

  pub fn is_asset_like(&self) -> bool {
    matches!(
      self,
      ModuleType::Asset | ModuleType::AssetInline | ModuleType::AssetResource
    )
  }

  pub fn is_wasm_like(&self) -> bool {
    matches!(self, ModuleType::WasmSync | ModuleType::WasmAsync)
  }

  pub fn is_js_auto(&self) -> bool {
    matches!(self, ModuleType::JsAuto)
  }

  pub fn is_js_esm(&self) -> bool {
    matches!(self, ModuleType::JsEsm)
  }

  pub fn is_js_dynamic(&self) -> bool {
    matches!(self, ModuleType::JsDynamic)
  }

  /// Webpack arbitrary determines the binary type from [NormalModule.binary](https://github.com/webpack/webpack/blob/1f99ad6367f2b8a6ef17cce0e058f7a67fb7db18/lib/NormalModule.js#L302)
  pub fn is_binary(&self) -> bool {
    matches!(self, ModuleType::AssetBytes) || self.is_asset_like() || self.is_wasm_like()
  }

  pub fn as_str(&self) -> &'static str {
    match self {
      ModuleType::JsAuto => "javascript/auto",
      ModuleType::JsEsm => "javascript/esm",
      ModuleType::JsDynamic => "javascript/dynamic",

      ModuleType::Css => "css",
      ModuleType::CssModule => "css/module",
      ModuleType::CssAuto => "css/auto",
      ModuleType::CssGlobal => "css/global",

      ModuleType::Json => "json",

      ModuleType::WasmSync => "webassembly/sync",
      ModuleType::WasmAsync => "webassembly/async",

      ModuleType::Asset => "asset",
      ModuleType::AssetSource => "asset/source",
      ModuleType::AssetResource => "asset/resource",
      ModuleType::AssetInline => "asset/inline",
      ModuleType::AssetBytes => "asset/bytes",
      ModuleType::Runtime => "runtime",
      ModuleType::Remote => "remote-module",
      ModuleType::Fallback => "fallback-module",
      ModuleType::ProvideShared => "provide-module",
      ModuleType::ConsumeShared => "consume-shared-module",
      ModuleType::ShareContainerShared => "share-container-shared-module",
      ModuleType::SelfReference => "self-reference-module",

      ModuleType::Custom(custom) => custom.as_str(),
    }
  }
}

impl fmt::Display for ModuleType {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "{}", self.as_str(),)
  }
}

impl From<&str> for ModuleType {
  fn from(value: &str) -> Self {
    match value {
      "mjs" => Self::JsEsm,
      "cjs" => Self::JsDynamic,
      "javascript/auto" => Self::JsAuto,
      "javascript/dynamic" => Self::JsDynamic,
      "javascript/esm" => Self::JsEsm,

      "css" => Self::Css,
      "css/module" => Self::CssModule,
      "css/auto" => Self::CssAuto,
      "css/global" => Self::CssGlobal,

      "json" => Self::Json,

      "webassembly/sync" => Self::WasmSync,
      "webassembly/async" => Self::WasmAsync,

      "asset" => Self::Asset,
      "asset/resource" => Self::AssetResource,
      "asset/source" => Self::AssetSource,
      "asset/inline" => Self::AssetInline,
      "asset/bytes" => Self::AssetBytes,

      custom => Self::Custom(custom.into()),
    }
  }
}

pub type ModuleLayer = String;

pub(crate) type SharedPluginDriver = Arc<PluginDriver>;

#[derive(Debug, Default)]
pub struct ChunkByUkey {
  inner: FxHashMap<ChunkUkey, Chunk>,
  // Mutable access to a chunk resets the lookup and its scan budget.
  file_lookup: chunk::ChunkFileLookup,
}

impl Clone for ChunkByUkey {
  // Copy the chunks for incremental recovery and rebuild the derived index on demand.
  fn clone(&self) -> Self {
    Self {
      inner: self.inner.clone(),
      file_lookup: Default::default(),
    }
  }

  fn clone_from(&mut self, source: &Self) {
    self.file_lookup = Default::default();
    self.inner.clone_from(&source.inner);
  }
}

impl ChunkByUkey {
  pub(crate) fn reserve_capacity(&mut self, total: usize) {
    self.inner.reserve(total.saturating_sub(self.inner.len()));
  }

  pub fn get(&self, ukey: &ChunkUkey) -> Option<&Chunk> {
    self.inner.get(ukey)
  }

  pub fn get_mut(&mut self, ukey: &ChunkUkey) -> Option<&mut Chunk> {
    self.file_lookup = Default::default();
    self.inner.get_mut(ukey)
  }

  pub fn get_many_mut<const N: usize>(
    &mut self,
    ukeys: [&ChunkUkey; N],
  ) -> [Option<&mut Chunk>; N] {
    self.file_lookup = Default::default();
    self.inner.get_disjoint_mut(ukeys)
  }

  pub fn expect_get(&self, ukey: &ChunkUkey) -> &Chunk {
    self
      .get(ukey)
      .unwrap_or_else(|| panic!("Chunk({ukey:?}) not found in ChunkByUkey"))
  }

  pub fn expect_get_mut(&mut self, ukey: &ChunkUkey) -> &mut Chunk {
    self
      .get_mut(ukey)
      .unwrap_or_else(|| panic!("Chunk({ukey:?}) not found in ChunkByUkey"))
  }

  pub fn add(&mut self, chunk: Chunk) -> &mut Chunk {
    self.file_lookup = Default::default();
    let ukey = chunk.ukey();
    debug_assert!(!self.inner.contains_key(&ukey));
    self.inner.entry(ukey).or_insert(chunk)
  }

  pub fn remove(&mut self, ukey: &ChunkUkey) -> Option<Chunk> {
    self.file_lookup = Default::default();
    self.inner.remove(ukey)
  }

  pub fn entry(
    &mut self,
    ukey: ChunkUkey,
  ) -> std::collections::hash_map::Entry<'_, ChunkUkey, Chunk> {
    self.file_lookup = Default::default();
    self.inner.entry(ukey)
  }

  pub fn contains(&self, ukey: &ChunkUkey) -> bool {
    self.inner.contains_key(ukey)
  }

  pub fn keys(&self) -> impl Iterator<Item = &ChunkUkey> {
    self.inner.keys()
  }

  pub fn values(&self) -> impl Iterator<Item = &Chunk> {
    self.inner.values()
  }

  pub fn values_mut(&mut self) -> impl Iterator<Item = &mut Chunk> {
    self.file_lookup = Default::default();
    self.inner.values_mut()
  }

  pub fn iter(&self) -> impl Iterator<Item = (&ChunkUkey, &Chunk)> {
    self.inner.iter()
  }

  pub fn iter_mut(&mut self) -> impl Iterator<Item = (&ChunkUkey, &mut Chunk)> {
    self.file_lookup = Default::default();
    self.inner.iter_mut()
  }

  #[allow(clippy::len_without_is_empty)]
  pub fn len(&self) -> usize {
    self.inner.len()
  }
}

#[derive(Debug, Default, Clone)]
pub struct ChunkGroupByUkey {
  inner: FxHashMap<ChunkGroupUkey, ChunkGroup>,
}

impl ChunkGroupByUkey {
  pub(crate) fn reserve_capacity(&mut self, total: usize) {
    self.inner.reserve(total.saturating_sub(self.inner.len()));
  }

  pub fn get(&self, ukey: &ChunkGroupUkey) -> Option<&ChunkGroup> {
    self.inner.get(ukey)
  }

  pub fn get_mut(&mut self, ukey: &ChunkGroupUkey) -> Option<&mut ChunkGroup> {
    self.inner.get_mut(ukey)
  }

  pub fn expect_get(&self, ukey: &ChunkGroupUkey) -> &ChunkGroup {
    self
      .get(ukey)
      .unwrap_or_else(|| panic!("ChunkGroup({ukey:?}) not found in ChunkGroupByUkey"))
  }

  pub fn expect_get_mut(&mut self, ukey: &ChunkGroupUkey) -> &mut ChunkGroup {
    self
      .get_mut(ukey)
      .unwrap_or_else(|| panic!("ChunkGroup({ukey:?}) not found in ChunkGroupByUkey"))
  }

  pub fn add(&mut self, chunk: ChunkGroup) -> &mut ChunkGroup {
    let ukey = chunk.ukey();
    debug_assert!(!self.inner.contains_key(&ukey));
    self.inner.entry(ukey).or_insert(chunk)
  }

  pub fn remove(&mut self, ukey: &ChunkGroupUkey) -> Option<ChunkGroup> {
    self.inner.remove(ukey)
  }

  pub fn contains(&self, ukey: &ChunkGroupUkey) -> bool {
    self.inner.contains_key(ukey)
  }

  pub fn keys(&self) -> impl Iterator<Item = &ChunkGroupUkey> {
    self.inner.keys()
  }

  pub fn values(&self) -> impl Iterator<Item = &ChunkGroup> {
    self.inner.values()
  }

  pub fn values_mut(&mut self) -> impl Iterator<Item = &mut ChunkGroup> {
    self.inner.values_mut()
  }

  pub fn iter(&self) -> impl Iterator<Item = (&ChunkGroupUkey, &ChunkGroup)> {
    self.inner.iter()
  }
}
