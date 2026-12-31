use std::{
  ops::{Deref, DerefMut},
  sync::{Arc, LazyLock},
};

use derive_more::Debug;
use futures::future::BoxFuture;
use rayon::prelude::*;
use rspack_collections::{IdentifierMap, IdentifierSet};
use rspack_core::{ChunkUkey, Compilation, Module, ModuleIdentifier, SourceType};
use rspack_error::Result;
use rspack_regex::RspackRegex;
use rustc_hash::{FxHashMap, FxHashSet};

pub type ChunkFilterFunc =
  Arc<dyn Fn(&ChunkUkey, &Compilation) -> BoxFuture<'static, Result<bool>> + Sync + Send>;

#[derive(Clone)]
pub enum ChunkFilter {
  Func(ChunkFilterFunc),
  All,
  Regex(RspackRegex),
  Async,
  Initial,
}

impl ChunkFilter {
  pub fn is_func(&self) -> bool {
    matches!(self, ChunkFilter::Func(_))
  }

  pub async fn test_func(&self, chunk_ukey: &ChunkUkey, compilation: &Compilation) -> Result<bool> {
    if let ChunkFilter::Func(func) = self {
      func(chunk_ukey, compilation).await
    } else {
      panic!("ChunkFilter is not a function");
    }
  }

  pub fn test_internal(&self, chunk_ukey: &ChunkUkey, compilation: &Compilation) -> bool {
    match self {
      ChunkFilter::Func(_) => panic!("ChunkFilter is a function"),
      ChunkFilter::All => true,
      ChunkFilter::Regex(re) => {
        let chunk = compilation
          .build_chunk_graph_artifact
          .chunk_by_ukey
          .expect_get(chunk_ukey);
        chunk.name().is_some_and(|name| re.test(name))
      }
      ChunkFilter::Async => {
        let chunk = compilation
          .build_chunk_graph_artifact
          .chunk_by_ukey
          .expect_get(chunk_ukey);
        !chunk.can_be_initial(&compilation.build_chunk_graph_artifact.chunk_group_by_ukey)
      }
      ChunkFilter::Initial => {
        let chunk = compilation
          .build_chunk_graph_artifact
          .chunk_by_ukey
          .expect_get(chunk_ukey);
        chunk.can_be_initial(&compilation.build_chunk_graph_artifact.chunk_group_by_ukey)
      }
    }
  }
}

pub type ModuleTypeFilter = Arc<dyn Fn(&dyn Module) -> bool + Send + Sync>;
pub type ModuleLayerFilter = Arc<dyn ModuleLayerFilterFn>;
pub type NativeModuleLayerFilterFn = dyn Fn(Option<&str>) -> bool + Send + Sync;

pub trait ModuleLayerFilterFn: Send + Sync {
  fn call(&self, layer: Option<String>) -> BoxFuture<'static, Result<bool>>;

  fn native(&self) -> Option<&NativeModuleLayerFilterFn> {
    None
  }
}

impl<F> ModuleLayerFilterFn for F
where
  F: Fn(Option<String>) -> BoxFuture<'static, Result<bool>> + Send + Sync,
{
  fn call(&self, layer: Option<String>) -> BoxFuture<'static, Result<bool>> {
    self(layer)
  }
}

struct NativeModuleLayerFilter<F>(F);

impl<F> ModuleLayerFilterFn for NativeModuleLayerFilter<F>
where
  F: Fn(Option<&str>) -> bool + Send + Sync + 'static,
{
  fn call(&self, layer: Option<String>) -> BoxFuture<'static, Result<bool>> {
    let matched = (self.0)(layer.as_deref());
    Box::pin(async move { Ok(matched) })
  }

  fn native(&self) -> Option<&NativeModuleLayerFilterFn> {
    Some(&self.0)
  }
}

pub fn create_native_module_layer_filter(
  filter: impl Fn(Option<&str>) -> bool + Send + Sync + 'static,
) -> ModuleLayerFilter {
  Arc::new(NativeModuleLayerFilter(filter))
}

static DEFAULT_MODULE_TYPE_FILTER: LazyLock<ModuleTypeFilter> =
  LazyLock::new(|| Arc::new(|_| true));
static DEFAULT_MODULE_LAYER_FILTER: LazyLock<ModuleLayerFilter> =
  LazyLock::new(|| create_native_module_layer_filter(|_| true));

pub fn create_default_module_type_filter() -> ModuleTypeFilter {
  Arc::clone(&DEFAULT_MODULE_TYPE_FILTER)
}

pub fn create_default_module_layer_filter() -> ModuleLayerFilter {
  Arc::clone(&DEFAULT_MODULE_LAYER_FILTER)
}

pub(crate) fn is_default_module_type_filter(filter: &ModuleTypeFilter) -> bool {
  Arc::ptr_eq(filter, &DEFAULT_MODULE_TYPE_FILTER)
}

pub(crate) fn is_default_module_layer_filter(filter: &ModuleLayerFilter) -> bool {
  Arc::ptr_eq(filter, &DEFAULT_MODULE_LAYER_FILTER)
}

pub fn create_async_chunk_filter() -> ChunkFilter {
  ChunkFilter::Async
}

pub fn create_initial_chunk_filter() -> ChunkFilter {
  ChunkFilter::Initial
}

pub fn create_all_chunk_filter() -> ChunkFilter {
  ChunkFilter::All
}

pub fn create_chunk_filter_from_str(chunks: &str) -> ChunkFilter {
  match chunks {
    "initial" => create_initial_chunk_filter(),
    "async" => create_async_chunk_filter(),
    "all" => create_all_chunk_filter(),
    _ => panic!("Invalid chunk type: {chunks}"),
  }
}

pub fn create_regex_chunk_filter_from_str(re: RspackRegex) -> ChunkFilter {
  ChunkFilter::Regex(re)
}

#[derive(Debug, Default, Clone)]
pub struct SplitChunkSizes(pub(crate) FxHashMap<SourceType, f64>);

impl SplitChunkSizes {
  pub fn empty() -> Self {
    Self(Default::default())
  }

  pub fn with_initial_value(default_size_types: &[SourceType], initial_bytes: f64) -> Self {
    Self(
      default_size_types
        .iter()
        .map(|ty| (*ty, initial_bytes))
        .collect(),
    )
  }

  /// Port https://github.com/webpack/webpack/blob/c1a5e4fdeef6c64b4f5624830de7abdecba6301a/lib/optimize/SplitChunksPlugin.js#L283-L290
  pub fn merge(mut self, other: &Self) -> Self {
    other.iter().for_each(|(ty, size)| {
      if !self.contains_key(ty) {
        self.insert(*ty, *size);
      }
    });

    self
  }

  pub fn combine_with(&mut self, other: &Self, combine: &impl Fn(f64, f64) -> f64) {
    let source_types = self
      .keys()
      .chain(other.keys())
      .copied()
      .collect::<FxHashSet<_>>();

    source_types.into_iter().for_each(|ty| {
      let self_size = self.get(&ty).copied();
      let other_size = other.get(&ty).copied();
      match (self_size, other_size) {
        (None, Some(size)) | (Some(size), None) => {
          self.insert(ty, size);
        }
        (Some(self_size), Some(other_size)) => {
          self.insert(ty, combine(self_size, other_size));
        }
        (None, None) => {}
      }
    })
  }

  pub fn bigger_than(&self, other: &Self) -> bool {
    self.iter().any(|(ty, ty_size)| {
      if *ty_size == 0.0 {
        false
      } else {
        let Some(other_size) = other.get(ty).copied() else {
          return false;
        };
        *ty_size > other_size
      }
    })
  }
  pub fn smaller_than(&self, other: &Self) -> bool {
    self.iter().any(|(ty, ty_size)| {
      if *ty_size == 0.0 {
        false
      } else {
        let Some(other_size) = other.get(ty).copied() else {
          return false;
        };
        *ty_size < other_size
      }
    })
  }

  pub fn add_by(&mut self, other: &Self) {
    self.combine_with(other, &|a, b| a + b)
  }

  pub fn subtract_by(&mut self, other: &Self) {
    self.combine_with(other, &|a, b| a - b)
  }
}

impl Deref for SplitChunkSizes {
  type Target = FxHashMap<SourceType, f64>;

  fn deref(&self) -> &Self::Target {
    &self.0
  }
}

impl DerefMut for SplitChunkSizes {
  fn deref_mut(&mut self) -> &mut Self::Target {
    &mut self.0
  }
}

pub fn get_module_sizes<T: ParallelIterator<Item = ModuleIdentifier>>(
  all_modules: T,
  compilation: &Compilation,
) -> ModuleSizes {
  let module_graph = compilation.get_module_graph();
  all_modules
    .map(|module| {
      let module = module_graph
        .module_by_identifier(&module)
        .expect("should have module");
      let sizes = match module.source_types(module_graph) {
        [ty] => {
          let size = module.size(Some(ty));
          let bytes = size as u32;
          // The bitwise round trip also excludes -0. Reuse the conversion
          // across candidates while keeping the original f64 for normal sums.
          if f64::from(bytes).to_bits() == size.to_bits() {
            SourceSizes::Exact((*ty, size), bytes)
          } else {
            SourceSizes::Single((*ty, size))
          }
        }
        types => SourceSizes::Other(
          types
            .iter()
            .map(|ty| (*ty, module.size(Some(ty))))
            .collect::<FxHashMap<_, _>>()
            .into_iter()
            .collect(),
        ),
      };
      (module.identifier(), ModuleSourceSizes(sizes))
    })
    .collect::<IdentifierMap<_>>()
}

#[derive(Debug)]
pub struct FallbackCacheGroup {
  #[debug(skip)]
  pub chunks_filter: ChunkFilter,
  pub min_size: SplitChunkSizes,
  pub max_async_size: SplitChunkSizes,
  pub max_initial_size: SplitChunkSizes,
  pub automatic_name_delimiter: String,
}

// Keep single entries inline. The exact byte count fits next to the enum
// discriminant without adding a separate flag to every module's size record.
#[derive(Debug)]
enum SourceSizes {
  Exact((SourceType, f64), u32),
  Single((SourceType, f64)),
  Other(Box<[(SourceType, f64)]>),
}

/// Immutable sizes retain the original map's iteration order for floating-point sums.
#[derive(Debug)]
pub struct ModuleSourceSizes(SourceSizes);

impl ModuleSourceSizes {
  fn as_slice(&self) -> &[(SourceType, f64)] {
    match &self.0 {
      SourceSizes::Exact(entry, _) | SourceSizes::Single(entry) => std::slice::from_ref(entry),
      SourceSizes::Other(entries) => entries,
    }
  }

  /// The sole contribution is an exactly representable nonnegative integer.
  pub(crate) fn is_exact_single_source(&self) -> bool {
    matches!(self.0, SourceSizes::Exact(..))
  }

  pub(crate) fn single_exact_integer(&self) -> Option<(SourceType, u64)> {
    match self.0 {
      SourceSizes::Exact((ty, _), bytes) => Some((ty, u64::from(bytes))),
      _ => None,
    }
  }

  pub fn iter(&self) -> impl Iterator<Item = (&SourceType, &f64)> {
    self.as_slice().iter().map(|(ty, size)| (ty, size))
  }

  pub fn values(&self) -> impl Iterator<Item = &f64> {
    self.as_slice().iter().map(|(_, size)| size)
  }

  pub fn get(&self, ty: &SourceType) -> Option<&f64> {
    self
      .as_slice()
      .iter()
      .find_map(|(source_type, size)| (source_type == ty).then_some(size))
  }

  pub fn contains_key(&self, ty: &SourceType) -> bool {
    self.get(ty).is_some()
  }

  pub fn is_empty(&self) -> bool {
    self.as_slice().is_empty()
  }
}

pub type ModuleSizes = IdentifierMap<ModuleSourceSizes>;

/// Returns a lossy mask for quickly proving that two chunk sets are disjoint. Chunk keys may
/// collide in the mask, so overlapping masks must always fall back to an exact check.
pub(crate) fn chunk_mask<'a>(chunks: impl Iterator<Item = &'a ChunkUkey>) -> u64 {
  chunks.fold(0, |mask, chunk| {
    mask | (1u64 << (chunk.as_u32() & (u64::BITS - 1)))
  })
}

#[derive(Debug)]
pub(crate) enum ModuleChunkMap {
  Shared {
    modules: IdentifierSet,
    chunks: FxHashSet<ChunkUkey>,
  },
  ByModule(IdentifierMap<FxHashSet<ChunkUkey>>),
}

impl ModuleChunkMap {
  pub fn chunk_mask(&self) -> u64 {
    match self {
      Self::Shared { chunks, .. } => chunk_mask(chunks.iter()),
      Self::ByModule(module_chunks) => chunk_mask(module_chunks.values().flatten()),
    }
  }

  pub fn get(&self, module: &ModuleIdentifier) -> Option<&FxHashSet<ChunkUkey>> {
    match self {
      Self::Shared { modules, chunks } => modules.contains(module).then_some(chunks),
      Self::ByModule(module_chunks) => module_chunks.get(module),
    }
  }

  pub fn insert_chunk(&mut self, module: ModuleIdentifier, chunk: ChunkUkey) {
    if let Self::Shared { modules, chunks } = self {
      let mut module_chunks = modules
        .iter()
        .map(|module| (*module, chunks.clone()))
        .collect::<IdentifierMap<_>>();
      module_chunks.entry(module).or_default().insert(chunk);
      *self = Self::ByModule(module_chunks);
      return;
    }
    let Self::ByModule(module_chunks) = self else {
      unreachable!();
    };
    module_chunks.entry(module).or_default().insert(chunk);
  }

  pub fn retain_modules(&mut self, modules_to_keep: &IdentifierSet) {
    match self {
      Self::Shared { modules, .. } => modules.retain(|module| modules_to_keep.contains(module)),
      Self::ByModule(module_chunks) => {
        module_chunks.retain(|module, _| modules_to_keep.contains(module));
      }
    }
  }
}
