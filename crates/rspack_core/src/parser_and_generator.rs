use std::{any::Any, borrow::Cow, cell::Cell, ops::Deref, sync::OnceLock};

use derive_more::with_trait::Debug;
use rspack_cacheable::{
  cacheable, cacheable_dyn,
  with::{AsMap, AsPreset, AsVec},
};
use rspack_error::{Result, TWithDiagnosticArray};
use rspack_hash::RspackHashDigest;
use rspack_intern::Atom;
use rspack_loader_runner::{AdditionalData, ParseMeta, ParseMetaValue, ResourceData};
use rspack_sources::BoxSource;
use rspack_util::{ext::AsAny, source_map::SourceMapKind};
use rustc_hash::{FxHashMap, FxHashSet};
use smol_str::SmolStr;
use swc_next_allocator::Allocator;
use thread_local::ThreadLocal;

use crate::{
  AsyncDependenciesBlock, BoxDependency, BoxLoader, BuildInfo, BuildMeta, ChunkGraph,
  CodeGenerationData, Compilation, CompilerOptions, ConcatenationScope, Context,
  DependencyCodeGenerationRef, DependencyId, DependencyLocation, DependencyRange,
  EvaluatedInlinableValue, FactoryMeta, GeneratorOptions, Module, ModuleCodeTemplate, ModuleGraph,
  ModuleIdentifier, ModuleLayer, ModuleType, NormalModule, ParserOptions, RuntimeSpec, SourceType,
  ValueCacheVersions,
};

/// SWC arenas shared by the modules in one graph repair.
#[derive(Debug, Default)]
pub struct AllocatorPool {
  // Some build contexts (e.g. concatenated modules) never parse JavaScript.
  #[debug(skip)]
  allocators: OnceLock<Box<ThreadLocal<Cell<Allocator>>>>,
}

impl AllocatorPool {
  pub fn get(&self) -> impl Deref<Target = Allocator> {
    let slot = self
      .allocators
      .get_or_init(Default::default)
      .get_or_default();
    // Leave a fresh allocator in the slot in case parsing reenters this worker.
    scopeguard::guard(slot.take(), move |mut allocator| {
      allocator.reset();
      // Reset keeps the largest chunk. Avoid retaining an unusually large
      // module's allocation on each worker for the rest of the build.
      if allocator.allocated_bytes() <= 512 * 1024 {
        slot.set(allocator);
      }
    })
  }
}

#[derive(Debug)]
pub struct ParseContext<'a> {
  pub allocator_pool: &'a AllocatorPool,
  pub source: BoxSource,
  pub module_context: &'a Context,
  pub module_identifier: ModuleIdentifier,
  pub module_type: &'a ModuleType,
  pub module_layer: Option<&'a ModuleLayer>,
  pub module_user_request: &'a str,
  pub module_parser_options: Option<&'a ParserOptions>,
  pub module_generator_options: Option<&'a GeneratorOptions>,
  pub module_source_map_kind: SourceMapKind,
  pub module_match_resource: Option<&'a ResourceData>,
  #[debug(skip)]
  pub loaders: &'a [BoxLoader],
  pub resource_data: &'a ResourceData,
  pub compiler_options: &'a CompilerOptions,
  pub value_cache_versions: &'a ValueCacheVersions,
  pub additional_data: Option<AdditionalData>,
  pub factory_meta: Option<&'a FactoryMeta>,
  pub parse_meta: ParseMeta,
  pub build_info: &'a mut BuildInfo,
  pub build_meta: &'a mut BuildMeta,
  pub runtime_template: &'a ModuleCodeTemplate,
}

impl<'a> ParseContext<'a> {
  /// Returns `module_match_resource` if present, otherwise falls back to `resource_data`.
  /// Use this for matching, module-type detection, and generated naming semantics (aligned with
  /// webpack's `NormalModule#getResource`), not for JS runtime semantics that require the
  /// original resource path or query.
  pub fn effective_resource_data(&self) -> &'a ResourceData {
    self.module_match_resource.unwrap_or(self.resource_data)
  }
}

#[cacheable]
#[derive(Debug, Default, Clone)]
pub struct CollectedTypeScriptInfo {
  #[cacheable(with=AsVec<AsPreset>)]
  pub type_exports: FxHashSet<Atom>,
  #[cacheable(with=AsMap<AsPreset>)]
  pub exported_enums: FxHashMap<Atom, TSEnumValue>,
}

#[cacheable_dyn]
impl ParseMetaValue for CollectedTypeScriptInfo {
  fn clone_parse_meta(&self) -> Box<dyn ParseMetaValue> {
    Box::new(self.clone())
  }

  fn into_any(self: Box<Self>) -> Box<dyn Any + Send + Sync> {
    self
  }
}

pub const COLLECTED_TYPESCRIPT_INFO_PARSE_META_KEY: &str = "rspack-collected-ts-info";

#[cacheable]
#[derive(Debug, Default, Clone)]
pub struct TSEnumValue(
  #[cacheable(with=AsMap<AsPreset>)] FxHashMap<Atom, Option<EvaluatedInlinableValue>>,
);

impl TSEnumValue {
  pub fn new(value: FxHashMap<Atom, Option<EvaluatedInlinableValue>>) -> Self {
    Self(value)
  }

  /// Property keys of the reverse mappings (`E[E["A"] = 0] = "A"`) that TypeScript
  /// generates for numeric enum members.
  pub fn reverse_mapping_names(&self) -> impl Iterator<Item = Atom> + '_ {
    self.0.values().filter_map(|value| match value {
      Some(EvaluatedInlinableValue::Number(n)) => {
        Some(Atom::from(rspack_util::ryu_js::Buffer::new().format(*n)))
      }
      _ => None,
    })
  }
}

impl Deref for TSEnumValue {
  type Target = FxHashMap<Atom, Option<EvaluatedInlinableValue>>;

  fn deref(&self) -> &Self::Target {
    &self.0
  }
}

#[derive(Debug)]
pub struct SideEffectsBailoutItem {
  pub loc: DependencyLocation,
  /// The type of AstNode
  pub ty: SmolStr,
}

impl SideEffectsBailoutItem {}

#[derive(Debug)]
pub struct SideEffectsBailoutItemWithSpan {
  pub range: DependencyRange,
  pub loc: Option<DependencyLocation>,
  /// The type of AstNode
  pub ty: SmolStr,
}

impl SideEffectsBailoutItemWithSpan {
  pub fn new(range: DependencyRange, loc: Option<DependencyLocation>, ty: SmolStr) -> Self {
    Self { range, loc, ty }
  }
}

#[derive(Debug)]
pub struct ParseResult {
  pub dependencies: Vec<BoxDependency>,
  pub blocks: Vec<Box<AsyncDependenciesBlock>>,
  pub presentational_dependencies: Vec<DependencyCodeGenerationRef>,
  pub code_generation_dependencies: Vec<DependencyId>,
  pub source: BoxSource,
  pub side_effects_bailout: Option<SideEffectsBailoutItem>,
}

#[derive(Debug)]
pub struct GenerateContext<'a> {
  pub compilation: &'a Compilation,
  pub runtime_template: &'a mut ModuleCodeTemplate,
  pub data: &'a mut CodeGenerationData,
  pub requested_source_type: SourceType,
  pub module_parser_options: Option<&'a ParserOptions>,
  pub module_generator_options: Option<&'a GeneratorOptions>,
  pub runtime: Option<&'a RuntimeSpec>,
  pub concatenation_scope: Option<&'a mut ConcatenationScope>,
}

#[async_trait::async_trait]
pub trait ParserAndGenerator: Send + Sync + Debug + AsAny {
  /// The source types that the generator can generate (the source types you can make requests for)
  fn source_types(&self, module: &dyn Module, module_graph: &ModuleGraph) -> &[SourceType];
  /// Parse the source and return the dependencies and the ast or source
  async fn parse<'a>(
    &mut self,
    parse_context: ParseContext<'a>,
  ) -> Result<TWithDiagnosticArray<ParseResult>>;
  /// Size of the original source
  fn size(&self, module: &dyn Module, source_type: Option<&SourceType>) -> f64;
  /// Generate source or AST based on the built source or AST
  async fn generate(
    &self,
    source: &BoxSource,
    module: &dyn Module,
    generate_context: &mut GenerateContext,
  ) -> Result<BoxSource>;

  fn get_concatenation_bailout_reason(
    &self,
    _module: &dyn Module,
    _mg: &ModuleGraph,
    _cg: &ChunkGraph,
  ) -> Option<Cow<'static, str>>;

  async fn get_runtime_hash(
    &self,
    _module: &NormalModule,
    compilation: &Compilation,
    _runtime: Option<&RuntimeSpec>,
  ) -> Result<RspackHashDigest> {
    Ok(RspackHashDigest::new(
      &[],
      &compilation.options.output.hash_digest,
    ))
  }

  fn has_runtime_hash(&self) -> bool {
    false
  }
}

impl dyn ParserAndGenerator + '_ {
  pub fn downcast_ref<D: Any>(&self) -> Option<&D> {
    self.as_any().downcast_ref::<D>()
  }

  pub fn downcast_mut<D: Any>(&mut self) -> Option<&mut D> {
    self.as_any_mut().downcast_mut::<D>()
  }

  pub fn is<D: Any>(&self) -> bool {
    self.downcast_ref::<D>().is_some()
  }
}
