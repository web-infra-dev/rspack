use std::{
  any::Any,
  borrow::Cow,
  fmt::{Debug, Display, Formatter},
  hash::BuildHasherDefault,
  sync::{Arc, LazyLock, UniqueArc, Weak},
};

use async_trait::async_trait;
use json::JsonValue;
use rspack_cacheable::{
  cacheable,
  with::{AsInner, AsMap, AsOption, AsPreset, AsVec, Skip},
};
use rspack_collections::{Identifier, IdentifierMap, SsoHashSet};
use rspack_error::{Diagnosable, Diagnostic, Result};
use rspack_fs::ReadableFileSystem;
use rspack_hash::{RspackHash, RspackHashDigest, RspackHasher, write_u64_hex};
use rspack_intern::{Atom, AtomSet, IndexAtomMap};
use rspack_paths::InternedPathSet;
use rspack_sources::BoxSource;
use rspack_util::{ext::AsAny, fx_hash::FxIndexMap, source_map::SourceMapKind};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use serde::Serialize;
use smol_str::SmolStr;
use swc_core::atoms::Wtf8Atom;

use crate::{
  BindingCell, ChunkGraph, ChunkUkey, CodeGenerationResultBuilder, Compilation, CompilationAssets,
  CompilationId, CompilerId, CompilerOptions, ConcatenationScope, ConnectionState, Context,
  CssExportType, CssExportsConvention, DependenciesBlock, DependenciesBlockData,
  DependencyCodeGenerationRef, DependencyId, ExportProvided, ExportsInfoArtifact, FileSystemInfo,
  GetTargetResult, ImportPhase, LoaderCache, ModuleCodeTemplate, ModuleExecutorHandle, ModuleGraph,
  ModuleGraphCacheArtifact, ModuleLayer, ModuleOptions, ModuleType, OptimizationBailoutItem,
  Resolve, ResolverFactory, RuntimeSpec, SharedPluginDriver, SideEffectsStateArtifact, Snapshot,
  SourceType, TypeReexportPresenceMode, cache::Etag,
  dependencies_block::dependencies_block_update_hash, get_target,
  value_cache_versions::ValueCacheVersions,
};

#[derive(Debug)]
pub struct BuildContext {
  pub compiler_id: CompilerId,
  pub compilation_id: CompilationId,
  pub compiler_options: Arc<CompilerOptions>,
  // Background task contexts can outlive a failed build and compiler.close().
  pub loader_cache: Weak<LoaderCache>,
  pub loader_build_dependencies_cache: Option<Arc<crate::LoaderBuildDependenciesCache>>,
  pub loader_cache_counters: Arc<crate::CacheCounters>,
  pub value_cache_versions: ValueCacheVersions,
  pub file_system_info: FileSystemInfo,
  pub resolver_factory: Arc<ResolverFactory>,
  pub module_executor: Option<ModuleExecutorHandle>,
  pub runtime_template: ModuleCodeTemplate,
  pub plugin_driver: SharedPluginDriver,
  pub fs: Arc<dyn ReadableFileSystem>,
}

impl BuildContext {
  pub fn compiler_id(&self) -> CompilerId {
    self.compiler_id
  }

  pub fn compilation_id(&self) -> CompilationId {
    self.compilation_id
  }

  pub fn compiler_options(&self) -> &Arc<CompilerOptions> {
    &self.compiler_options
  }

  pub fn fs(&self) -> &Arc<dyn ReadableFileSystem> {
    &self.fs
  }

  pub fn resolver_factory(&self) -> &Arc<ResolverFactory> {
    &self.resolver_factory
  }

  pub fn plugin_driver(&self) -> &SharedPluginDriver {
    &self.plugin_driver
  }

  pub fn file_system_info(&self) -> &FileSystemInfo {
    &self.file_system_info
  }

  pub fn module_executor(&self) -> Option<&ModuleExecutorHandle> {
    self.module_executor.as_ref()
  }

  pub fn loader_cache(&self) -> Option<Arc<LoaderCache>> {
    self.loader_cache.upgrade()
  }

  pub fn loader_build_dependencies_cache(&self) -> Option<&crate::LoaderBuildDependenciesCache> {
    self.loader_build_dependencies_cache.as_deref()
  }

  pub fn loader_cache_counters(&self) -> &crate::CacheCounters {
    &self.loader_cache_counters
  }
}

/// Build outputs and build metadata shared via `Arc` between a [`Module`] and `ModuleBuildCache`.
#[cacheable]
#[derive(Debug, Default)]
pub struct ModuleBuildResult {
  pub dependencies_block: DependenciesBlockData,
  #[cacheable(with=AsOption<AsPreset>)]
  pub source: Option<BoxSource>,
  pub diagnostics: Vec<Diagnostic>,
  pub error: Option<usize>,
  pub code_generation_dependencies: Vec<DependencyId>,
  pub presentational_dependencies: Vec<DependencyCodeGenerationRef>,
  pub build_info: BuildInfo,
  pub build_meta: BuildMeta,
  pub parsed: bool,
  pub source_map_kind: SourceMapKind,
}

impl ModuleBuildResult {
  pub fn build_info(&self) -> &BuildInfo {
    &self.build_info
  }

  pub fn build_info_mut(&mut self) -> &mut BuildInfo {
    &mut self.build_info
  }

  pub fn build_meta(&self) -> &BuildMeta {
    &self.build_meta
  }

  pub fn error(&self) -> Option<&Diagnostic> {
    self.error.map(|index| &self.diagnostics[index])
  }

  pub fn mark_as_errored(&mut self, error_index: usize) {
    self.build_meta = Default::default();
    self.error = Some(error_index);
  }

  pub fn freeze_build_assets(&self) {
    self.build_info.assets.freeze();
  }

  pub fn extend_build_assets(&self, assets: CompilationAssets) {
    self
      .build_info
      .assets
      .update(|build_assets| build_assets.extend(assets));
  }
}

#[derive(Debug)]
enum ModuleBuildResultInner {
  Unbuilt(UniqueArc<ModuleBuildResult>),
  Built(Arc<ModuleBuildResult>),
}

/// Lifecycle state of a module's build result across factory setup, build, and cache sharing.
#[derive(Debug)]
pub struct ModuleBuildResultState(ModuleBuildResultInner);

impl Default for ModuleBuildResultState {
  fn default() -> Self {
    Self::new(ModuleBuildResult::default())
  }
}

impl ModuleBuildResultState {
  pub fn new(build_result: ModuleBuildResult) -> Self {
    Self(ModuleBuildResultInner::Unbuilt(UniqueArc::new(
      build_result,
    )))
  }

  pub fn get(&self) -> &ModuleBuildResult {
    match &self.0 {
      ModuleBuildResultInner::Unbuilt(build_result) => build_result,
      ModuleBuildResultInner::Built(build_result) => build_result,
    }
  }

  pub fn get_mut(&mut self) -> &mut ModuleBuildResult {
    match &mut self.0 {
      ModuleBuildResultInner::Unbuilt(build_result) => build_result,
      ModuleBuildResultInner::Built(_) => {
        panic!("module build result cannot be mutated after publishing")
      }
    }
  }

  pub(crate) fn built(&self) -> Option<&Arc<ModuleBuildResult>> {
    match &self.0 {
      ModuleBuildResultInner::Built(build_result) => Some(build_result),
      ModuleBuildResultInner::Unbuilt(_) => None,
    }
  }

  pub(crate) fn finish(&mut self) {
    if matches!(self.0, ModuleBuildResultInner::Built(_)) {
      return;
    }
    let slot = std::ptr::from_mut(&mut self.0);
    // SAFETY: `UniqueArc::into_arc` is infallible and cannot unwind, so `slot` is
    // immediately overwritten with a valid `Built` value before anything can observe it.
    unsafe {
      let next = match slot.read() {
        ModuleBuildResultInner::Unbuilt(build_result) => {
          ModuleBuildResultInner::Built(UniqueArc::into_arc(build_result))
        }
        built => built,
      };
      slot.write(next);
    }
  }

  pub(crate) fn set_built(&mut self, build_result: Arc<ModuleBuildResult>) {
    self.0 = ModuleBuildResultInner::Built(build_result);
  }
}

impl std::ops::Deref for ModuleBuildResultState {
  type Target = ModuleBuildResult;

  fn deref(&self) -> &Self::Target {
    self.get()
  }
}

impl std::ops::DerefMut for ModuleBuildResultState {
  fn deref_mut(&mut self) -> &mut Self::Target {
    self.get_mut()
  }
}

/// Policy controlling whether a module participates in `ModuleBuildCache`
/// and the optional validation token derived from build inputs not encoded in `identifier()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuildCachePolicy {
  /// Do not restore from or store into `ModuleBuildCache`.
  Disabled,
  /// Participate in `ModuleBuildCache`, optionally keyed by an extra validation token.
  Enabled(Option<Etag>),
}

/// Context used to decide whether a previously built module result is still valid.
pub struct NeedBuildContext<'a> {
  pub build_result: &'a ModuleBuildResult,
  pub file_system_info: &'a FileSystemInfo,
  pub value_cache_versions: &'a ValueCacheVersions,
  pub compiler_options: &'a CompilerOptions,
  pub force_build: bool,
}

impl<'a> NeedBuildContext<'a> {
  pub fn new(
    build_result: &'a ModuleBuildResult,
    file_system_info: &'a FileSystemInfo,
    value_cache_versions: &'a ValueCacheVersions,
    compiler_options: &'a CompilerOptions,
    force_build: bool,
  ) -> Self {
    Self {
      build_result,
      file_system_info,
      value_cache_versions,
      compiler_options,
      force_build,
    }
  }
}

#[cacheable]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RscModuleType {
  /// Represents a server entry module with "use server-entry" directive.
  ///
  /// Transformation flow:
  /// 1. Original module with "use server-entry" is transformed into a proxy module
  /// 2. The proxy module (with `module_type = ServerEntry`) imports the original implementation
  /// 3. The original implementation module may resulting in `module_type = Client`
  ///
  /// Note: "use server" and "use client" directives can coexist in the same file.
  ServerEntry,
  Server,
  Client,
}

#[cacheable]
#[derive(Debug, Clone)]
pub struct RscMeta {
  pub module_type: RscModuleType,

  #[cacheable(with=AsVec<AsPreset>)]
  pub server_refs: Vec<Wtf8Atom>,

  #[cacheable(with=AsVec<AsPreset>)]
  pub client_refs: Vec<Wtf8Atom>,

  /// Whether this server component uses `import.meta.rspackRsc`.
  ///
  /// RSC client manifest collection uses this to find the module's transitive
  /// CSS dependencies, so they can be exposed through `entryCssFiles` and
  /// rendered by `loadCss()`.
  pub import_meta_rsc: bool,

  pub is_cjs: bool,

  #[cacheable(with=AsMap<AsPreset, AsPreset>)]
  pub action_ids: IndexAtomMap<Atom>,
}

#[cacheable]
#[derive(Debug, Clone, Copy)]
pub enum CanonicalizedDataUrlOption {
  Source,
  Bytes,
  Asset(bool),
}

impl CanonicalizedDataUrlOption {
  pub fn is_source(&self) -> bool {
    matches!(self, Self::Source)
  }

  pub fn is_bytes(&self) -> bool {
    matches!(self, Self::Bytes)
  }

  pub fn is_inline(&self) -> bool {
    matches!(self, Self::Asset(true))
  }

  pub fn is_resource(&self) -> bool {
    matches!(self, Self::Asset(false))
  }
}

/// Index into the module graph; CSS export dependencies own the values.
pub type CssExports = FxIndexMap<SmolStr, DependencyId>;
pub type CssLocalNames = HashMap<SmolStr, DependencyId>;

#[cacheable]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CssLayer {
  Anonymous,
  Named(#[cacheable(with=AsPreset)] SmolStr),
}

#[cacheable]
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct CssModuleRenderCondition {
  #[cacheable(with=AsOption<AsPreset>)]
  pub media: Option<SmolStr>,
  #[cacheable(with=AsOption<AsPreset>)]
  pub supports: Option<SmolStr>,
  pub layer: Option<CssLayer>,
}

impl CssModuleRenderCondition {
  pub fn new(media: Option<SmolStr>, supports: Option<SmolStr>, layer: Option<CssLayer>) -> Self {
    Self {
      media,
      supports,
      layer,
    }
  }

  pub fn is_empty(&self) -> bool {
    self.media.is_none() && self.supports.is_none() && self.layer.is_none()
  }
}

pub fn iter_css_module_render_conditions<'a>(
  inherited_render_conditions: &'a [CssModuleRenderCondition],
  render_condition: &'a CssModuleRenderCondition,
) -> impl Iterator<Item = &'a CssModuleRenderCondition> {
  inherited_render_conditions
    .iter()
    .chain(std::iter::once(render_condition))
    .filter(|condition| !condition.is_empty())
}

pub fn css_module_render_conditions_identifier<'a>(
  conditions: impl IntoIterator<Item = &'a CssModuleRenderCondition>,
) -> Option<String> {
  let mut key = String::new();
  let mut count = 0;
  for condition in conditions
    .into_iter()
    .filter(|condition| !condition.is_empty())
  {
    count += 1;
    let layer = match &condition.layer {
      Some(CssLayer::Anonymous) => "<anonymous>",
      Some(CssLayer::Named(layer)) => layer.as_str(),
      None => "",
    };
    push_css_module_identifier_part(&mut key, layer);
    push_css_module_identifier_part(&mut key, condition.supports.as_deref().unwrap_or_default());
    push_css_module_identifier_part(&mut key, condition.media.as_deref().unwrap_or_default());
  }

  if count == 0 {
    None
  } else {
    Some(format!("conditions={count}{key}"))
  }
}

pub fn push_css_module_identifier_part(identifier: &mut String, value: &str) {
  identifier.push('|');
  identifier.push_str(rspack_util::itoa::Buffer::new().format(value.len()));
  identifier.push(':');
  identifier.push_str(value);
}

#[cacheable]
#[derive(Debug, Clone, Default)]
pub struct CssBuildInfo {
  pub export_type: Option<CssExportType>,
  pub exports_convention: CssExportsConvention,
  pub has_charset: bool,
  pub css_import_dependency: bool,
  #[cacheable(with=AsMap<AsPreset>)]
  pub exports: CssExports,
  #[cacheable(with=AsMap<AsPreset>)]
  pub local_names: CssLocalNames,
  /// Conditions inherited from parent CSS modules.
  ///
  /// Webpack stores the current module condition before inherited conditions.
  /// Rspack stores inherited conditions from outermost to innermost
  pub inherited_render_conditions: Vec<CssModuleRenderCondition>,
}

impl CssBuildInfo {
  pub fn exports(&self) -> Option<&CssExports> {
    (!self.exports.is_empty()).then_some(&self.exports)
  }

  pub fn local_names(&self) -> Option<&CssLocalNames> {
    (!self.local_names.is_empty()).then_some(&self.local_names)
  }

  pub fn render_conditions(&self) -> impl Iterator<Item = &CssModuleRenderCondition> {
    self
      .inherited_render_conditions
      .iter()
      .filter(|condition| !condition.is_empty())
  }

  pub fn has_render_conditions(&self) -> bool {
    self.render_conditions().next().is_some()
  }
}

#[cacheable]
#[derive(Debug, Clone)]
pub struct IsolatedDts {
  pub resource_path: String,
  pub code: String,
  pub references: Vec<String>,
}

#[cacheable]
#[derive(Debug, Clone, Copy)]
pub struct AssetBuildInfo {
  pub data_url: CanonicalizedDataUrlOption,
}

/// Keep file dependencies inline after the loader finishes. Most modules
/// need none of the other three sets for watching or cache validation.
#[cacheable]
#[derive(Debug, Default)]
pub struct ModuleBuildDependencies {
  pub file: InternedPathSet,
  #[cacheable(with=AsOption<AsInner>)]
  extras: Option<Box<ModuleBuildDependencyExtras>>,
}

#[cacheable]
#[derive(Debug, Default)]
struct ModuleBuildDependencyExtras {
  context: InternedPathSet,
  missing: InternedPathSet,
  build: InternedPathSet,
}

impl From<crate::LoaderDependencies> for ModuleBuildDependencies {
  fn from(dependencies: crate::LoaderDependencies) -> Self {
    let crate::LoaderDependencies {
      file,
      context,
      missing,
      build,
    } = dependencies;
    let extras = (!context.is_empty() || !missing.is_empty() || !build.is_empty()).then(|| {
      Box::new(ModuleBuildDependencyExtras {
        context,
        missing,
        build,
      })
    });
    Self { file, extras }
  }
}

static EMPTY_DEPENDENCIES: InternedPathSet =
  InternedPathSet::with_hasher(BuildHasherDefault::new());

impl ModuleBuildDependencies {
  pub fn context(&self) -> &InternedPathSet {
    self
      .extras
      .as_ref()
      .map_or(&EMPTY_DEPENDENCIES, |extras| &extras.context)
  }

  pub(crate) fn context_mut(&mut self) -> &mut InternedPathSet {
    &mut self.extras.get_or_insert_default().context
  }

  pub fn missing(&self) -> &InternedPathSet {
    self
      .extras
      .as_ref()
      .map_or(&EMPTY_DEPENDENCIES, |extras| &extras.missing)
  }

  pub fn build(&self) -> &InternedPathSet {
    self
      .extras
      .as_ref()
      .map_or(&EMPTY_DEPENDENCIES, |extras| &extras.build)
  }
}

/// Parser and plugin reasons kept in the module build cache.
#[cacheable]
#[derive(Debug)]
pub enum ModuleConcatenationBailout {
  Eval,
  TopLevelReturn,
  TopLevelUsing,
  ModuleId,
  ModuleLoaded,
  ImportMetaMain,
  HotModuleReplacement,
  ReferencedBy(#[cacheable(with=AsPreset)] Atom),
}

impl ModuleConcatenationBailout {
  pub fn message(&self, module: ModuleIdentifier) -> Cow<'static, str> {
    match self {
      Self::Eval => "Module uses eval()".into(),
      Self::TopLevelReturn => "Module uses top-level return".into(),
      Self::TopLevelUsing => "Module uses a top-level using declaration".into(),
      Self::ModuleId => "Module uses module.id".into(),
      Self::ModuleLoaded => "Module uses module.loaded".into(),
      Self::ImportMetaMain => "Module uses import.meta.main".into(),
      Self::HotModuleReplacement => "Module uses Hot Module Replacement".into(),
      Self::ReferencedBy(explanation) => {
        format!("Module uses Module {module} is referenced by {explanation}").into()
      }
    }
  }
}

#[cacheable]
#[derive(Debug, Default)]
pub struct JsBuildInfoExtras {
  #[cacheable(with=AsVec<AsPreset>)]
  pub mutated_bindings: HashSet<Atom>,
  pub all_star_exports: Vec<DependencyId>,
  #[cacheable(with=AsOption<AsVec<AsPreset>>)]
  pub side_effects_free: Option<AtomSet>,
  pub module_concatenation_bailout: Option<ModuleConcatenationBailout>,
  pub rsc: Option<Box<RscMeta>>,
  pub isolated_dts: Option<Box<IsolatedDts>>,
  #[cacheable(with=AsVec)]
  pub deferred_pure_checks: HashSet<DeferredPureCheck>,
}

#[cacheable]
#[derive(Debug, Default)]
pub struct JsBuildInfo {
  pub value_dependencies: HashMap<Box<str>, Box<str>>,
  #[cacheable(with=AsVec<AsPreset>)]
  pub esm_named_exports: HashSet<Atom>,
  #[cacheable(with=AsOption<AsVec<AsPreset>>)]
  pub top_level_declarations: Option<AtomSet>,
  /// Type-only exports collected from TypeScript sources.
  /// `Some(_)` indicates the module was transpiled from TypeScript with type info collection
  /// enabled, even when the set is empty.
  #[cacheable(with=AsOption<AsVec<AsPreset>>)]
  pub type_exports: Option<HashSet<Atom>>,
  pub has_direct_eval: bool,
  pub need_create_require: bool,
  /// Whether parsing observed access to the current CommonJS factory's export surface or an
  /// escape path that may expose it.
  /// `Some(false)` means an eligible `javascript/auto` module was parsed without observing an
  /// access. `None` means this signal is unavailable and must not relax concatenation bailouts.
  pub module_exports_accessed: Option<bool>,
  pub inline_exports: bool,
  pub type_reexports_presence: TypeReexportPresenceMode,
  /// Cold JS-only metadata boxed on demand so ordinary JS/TS modules avoid an extra heap allocation.
  #[cacheable(with=AsOption<AsInner>)]
  extras: Option<Box<JsBuildInfoExtras>>,
}

impl JsBuildInfo {
  #[inline]
  pub fn extras(&self) -> Option<&JsBuildInfoExtras> {
    self.extras.as_deref()
  }

  #[inline]
  pub fn extras_mut(&mut self) -> &mut JsBuildInfoExtras {
    self.extras.get_or_insert_default()
  }

  #[inline]
  pub fn as_extras_mut(&mut self) -> Option<&mut JsBuildInfoExtras> {
    self.extras.as_deref_mut()
  }

  #[inline]
  pub fn is_binding_mutated(&self, name: &Atom) -> bool {
    self
      .extras()
      .is_some_and(|extras| extras.mutated_bindings.contains(name))
  }

  #[inline]
  pub fn all_star_exports(&self) -> &[DependencyId] {
    self
      .extras()
      .map_or(&[], |extras| extras.all_star_exports.as_slice())
  }

  #[inline]
  pub fn side_effects_free(&self) -> Option<&AtomSet> {
    self
      .extras()
      .and_then(|extras| extras.side_effects_free.as_ref())
  }

  #[inline]
  pub fn module_concatenation_bailout(&self) -> Option<&ModuleConcatenationBailout> {
    self
      .extras()
      .and_then(|extras| extras.module_concatenation_bailout.as_ref())
  }

  #[inline]
  pub fn rsc(&self) -> Option<&RscMeta> {
    self.extras().and_then(|extras| extras.rsc.as_deref())
  }

  #[inline]
  pub fn isolated_dts(&self) -> Option<&IsolatedDts> {
    self
      .extras()
      .and_then(|extras| extras.isolated_dts.as_deref())
  }

  #[inline]
  pub fn deferred_pure_checks(&self) -> Option<&HashSet<DeferredPureCheck>> {
    self.extras().map(|extras| &extras.deferred_pure_checks)
  }
}

#[cacheable]
#[derive(Debug, Default)]
pub enum BuildInfoPayload {
  /// Raw / External / Context / Wasm etc. modules without a specialized payload: 0 heap allocations.
  #[default]
  None,
  Js(JsBuildInfo),
  Css(CssBuildInfo),
  Asset(AssetBuildInfo),
  Json(#[cacheable(with=AsPreset)] JsonValue),
}

#[cacheable]
#[derive(Debug)]
pub struct BuildInfo {
  /// Whether the result is cacheable, i.e shared between builds.
  pub cacheable: bool,
  pub hash: Option<RspackHashDigest>,
  pub strict: bool,
  pub module_argument: ModuleArgument,
  pub exports_argument: ExportsArgument,
  pub dependencies: ModuleBuildDependencies,
  /// Snapshot used by `need_build` when validating a cached module.
  #[cacheable(with=AsInner)]
  pub snapshot: once_cell::race::OnceBox<Snapshot>,
  pub payload: BuildInfoPayload,
  /// Bailouts produced during module builds, before compilation-specific optimizations.
  pub optimization_bailouts: Vec<OptimizationBailoutItem>,
  #[cacheable(with=AsInner)]
  pub assets: BindingCell<crate::FreezeLock<CompilationAssets>>,
  pub module: bool,
  /// Whether this non-JS module is known to declare no top-level bindings (e.g.
  /// `ExternalModule`, `ContainerEntryModule`, `RscEntryModule`) without allocating `JsBuildInfo`.
  known_empty_top_level_declarations: bool,
  pub import_phase: ImportPhase,
  /// Custom fields from JS loaders and plugins. Most modules have none.
  pub extras: crate::Extras,
  /// Monotonic version bumped whenever a worker mutates `extras`, used by the
  /// binding layer to detect stale cached JS `buildInfo` objects.
  #[cacheable(with=Skip)]
  pub extras_version: u64,
}

impl Default for BuildInfo {
  fn default() -> Self {
    Self {
      cacheable: true,
      hash: None,
      strict: false,
      module_argument: Default::default(),
      exports_argument: Default::default(),
      dependencies: Default::default(),
      snapshot: once_cell::race::OnceBox::new(),
      payload: BuildInfoPayload::None,
      optimization_bailouts: Vec::new(),
      assets: Default::default(),
      module: false,
      known_empty_top_level_declarations: false,
      import_phase: ImportPhase::Evaluation,
      extras: crate::Extras::default(),
      extras_version: 0,
    }
  }
}

impl BuildInfo {
  #[inline]
  pub fn js(&self) -> Option<&JsBuildInfo> {
    match &self.payload {
      BuildInfoPayload::Js(js) => Some(js),
      _ => None,
    }
  }

  #[inline]
  pub fn js_mut(&mut self) -> &mut JsBuildInfo {
    if matches!(self.payload, BuildInfoPayload::None) {
      self.payload = BuildInfoPayload::Js(JsBuildInfo::default());
    }
    match &mut self.payload {
      BuildInfoPayload::Js(js) => js,
      other => unreachable!(
        "expected Js or None build info payload, found {:?}",
        std::mem::discriminant(other)
      ),
    }
  }

  #[inline]
  pub fn as_js_mut(&mut self) -> Option<&mut JsBuildInfo> {
    match &mut self.payload {
      BuildInfoPayload::Js(js) => Some(js),
      _ => None,
    }
  }

  #[inline]
  pub fn css(&self) -> Option<&CssBuildInfo> {
    match &self.payload {
      BuildInfoPayload::Css(css) => Some(css),
      _ => None,
    }
  }

  #[inline]
  pub fn css_mut(&mut self) -> &mut CssBuildInfo {
    if matches!(self.payload, BuildInfoPayload::None) {
      self.payload = BuildInfoPayload::Css(CssBuildInfo::default());
    }
    match &mut self.payload {
      BuildInfoPayload::Css(css) => css,
      other => unreachable!(
        "expected Css or None build info payload, found {:?}",
        std::mem::discriminant(other)
      ),
    }
  }

  #[inline]
  pub fn asset(&self) -> Option<&AssetBuildInfo> {
    match &self.payload {
      BuildInfoPayload::Asset(asset) => Some(asset),
      _ => None,
    }
  }

  #[inline]
  pub fn set_asset(&mut self, asset: AssetBuildInfo) {
    debug_assert!(matches!(
      self.payload,
      BuildInfoPayload::None | BuildInfoPayload::Asset(_)
    ));
    self.payload = BuildInfoPayload::Asset(asset);
  }

  #[inline]
  pub fn json_data(&self) -> Option<&JsonValue> {
    match &self.payload {
      BuildInfoPayload::Json(json) => Some(json),
      _ => None,
    }
  }

  #[inline]
  pub fn set_json_data(&mut self, data: JsonValue) {
    debug_assert!(matches!(
      self.payload,
      BuildInfoPayload::None | BuildInfoPayload::Json(_)
    ));
    self.payload = BuildInfoPayload::Json(data);
  }

  #[inline]
  pub fn value_dependencies(&self) -> Option<&HashMap<Box<str>, Box<str>>> {
    self.js().map(|js| &js.value_dependencies)
  }

  #[inline]
  pub fn has_value_dependency_diff(&self, value_cache_version: &ValueCacheVersions) -> bool {
    self
      .value_dependencies()
      .is_some_and(|deps| value_cache_version.has_diff(deps))
  }

  #[inline]
  pub fn top_level_declarations(&self) -> Option<&AtomSet> {
    if let Some(js) = self.js() {
      js.top_level_declarations.as_ref()
    } else if self.known_empty_top_level_declarations {
      static EMPTY_TOP_LEVEL_DECLARATIONS: LazyLock<AtomSet> = LazyLock::new(AtomSet::default);
      Some(&EMPTY_TOP_LEVEL_DECLARATIONS)
    } else {
      None
    }
  }

  #[inline]
  pub fn set_empty_top_level_declarations(&mut self) {
    self.known_empty_top_level_declarations = true;
  }
}

#[cacheable]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum BuildMetaExportsType {
  #[default]
  Unset,
  Default,
  Namespace,
  Flagged,
  Dynamic,
}

impl From<&str> for BuildMetaExportsType {
  fn from(value: &str) -> Self {
    match value {
      "unset" => BuildMetaExportsType::Unset,
      "default" => BuildMetaExportsType::Default,
      "namespace" => BuildMetaExportsType::Namespace,
      "flagged" => BuildMetaExportsType::Flagged,
      "dynamic" => BuildMetaExportsType::Dynamic,
      _ => unreachable!(),
    }
  }
}

impl Display for BuildMetaExportsType {
  fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
    f.write_str(self.as_str())
  }
}

impl BuildMetaExportsType {
  fn as_str(&self) -> &'static str {
    match self {
      BuildMetaExportsType::Unset => "unset",
      BuildMetaExportsType::Default => "default",
      BuildMetaExportsType::Namespace => "namespace",
      BuildMetaExportsType::Flagged => "flagged",
      BuildMetaExportsType::Dynamic => "dynamic",
    }
  }

  pub fn description(&self) -> &'static str {
    match self {
      BuildMetaExportsType::Unset => "unknown exports (runtime-defined)",
      BuildMetaExportsType::Default => "default exports",
      BuildMetaExportsType::Namespace => "namespace exports",
      BuildMetaExportsType::Flagged => "flagged exports",
      BuildMetaExportsType::Dynamic => "dynamic exports",
    }
  }
}

#[derive(Debug, Clone, Copy, Hash)]
pub enum ExportsType {
  DefaultOnly,
  Namespace,
  DefaultWithNamed,
  Dynamic,
}

impl Display for ExportsType {
  fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
    f.write_str(self.as_str())
  }
}

impl ExportsType {
  fn as_str(&self) -> &'static str {
    match self {
      ExportsType::DefaultOnly => "default-only",
      ExportsType::Namespace => "namespace",
      ExportsType::DefaultWithNamed => "default-with-named",
      ExportsType::Dynamic => "dynamic",
    }
  }
}

#[cacheable]
#[derive(Debug, Default, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum BuildMetaDefaultObject {
  #[default]
  False,
  Redirect,
  // Must match webpack / Display (`redirect-warn`), not serde camelCase (`redirectWarn`).
  // camelCase broke DllPlugin manifests consumed by DllReferencePlugin (see #15010).
  #[serde(rename = "redirect-warn")]
  RedirectWarn,
}

impl Display for BuildMetaDefaultObject {
  fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
    f.write_str(self.as_str())
  }
}

impl BuildMetaDefaultObject {
  fn as_str(&self) -> &'static str {
    match self {
      BuildMetaDefaultObject::False => "false",
      BuildMetaDefaultObject::Redirect => "redirect",
      BuildMetaDefaultObject::RedirectWarn => "redirect-warn",
    }
  }
}

#[cacheable]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DeferredPureCheck {
  #[cacheable(with=AsPreset)]
  pub atom: Atom,
  pub dep_id: DependencyId,
  pub start: u32,
  pub end: u32,
}

#[cacheable]
#[derive(Debug, Default, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ModuleArgument {
  #[default]
  Module,
  RspackModule,
}

impl Display for ModuleArgument {
  fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
    f.write_str(self.as_str())
  }
}

impl ModuleArgument {
  fn as_str(&self) -> &'static str {
    match self {
      ModuleArgument::Module => "module",
      ModuleArgument::RspackModule => "__webpack_module__",
    }
  }
}

#[cacheable]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ExportsArgument {
  #[default]
  Exports,
  RspackExports,
}

impl Display for ExportsArgument {
  fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
    f.write_str(self.as_str())
  }
}

impl ExportsArgument {
  fn as_str(&self) -> &'static str {
    match self {
      ExportsArgument::Exports => "exports",
      ExportsArgument::RspackExports => "__webpack_exports__",
    }
  }
}

#[cacheable]
#[derive(Debug, Default, Clone, Copy, Serialize, rspack_hash::RspackHash)]
#[serde(rename_all = "camelCase")]
pub struct BuildMeta {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub strict_esm_module: Option<bool>,
  // same as is_async https://github.com/webpack/webpack/blob/3919c844eca394d73ca930e4fc5506fb86e2b094/lib/Module.js#L107
  #[serde(skip_serializing_if = "Option::is_none")]
  pub has_top_level_await: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub esm: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub is_css_module: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub need_id_in_concatenation: Option<bool>,
  pub exports_type: BuildMetaExportsType,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub default_object: Option<BuildMetaDefaultObject>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub side_effect_free: Option<bool>,
}

impl BuildMeta {
  pub fn strict_esm_module(&self) -> bool {
    self.strict_esm_module.unwrap_or(false)
  }

  pub fn has_top_level_await(&self) -> bool {
    self.has_top_level_await.unwrap_or(false)
  }

  pub fn esm(&self) -> bool {
    self.esm.unwrap_or(false)
  }

  pub fn is_css_module(&self) -> bool {
    self.is_css_module.unwrap_or(false)
  }

  pub fn need_id_in_concatenation(&self) -> bool {
    self.need_id_in_concatenation.unwrap_or(false)
  }

  pub fn exports_type(&self) -> BuildMetaExportsType {
    self.exports_type
  }

  pub fn default_object(&self) -> BuildMetaDefaultObject {
    self.default_object.unwrap_or(BuildMetaDefaultObject::False)
  }

  pub fn side_effect_free(&self) -> bool {
    self.side_effect_free.unwrap_or(false)
  }

  pub fn set_strict_esm_module(&mut self, value: bool) {
    self.strict_esm_module = Some(value);
  }

  pub fn set_has_top_level_await(&mut self, value: bool) {
    self.has_top_level_await = Some(value);
  }

  pub fn set_esm(&mut self, value: bool) {
    self.esm = Some(value);
  }

  pub fn set_is_css_module(&mut self, value: bool) {
    self.is_css_module = Some(value);
  }

  pub fn set_need_id_in_concatenation(&mut self, value: bool) {
    self.need_id_in_concatenation = Some(value);
  }

  pub fn set_exports_type(&mut self, value: BuildMetaExportsType) {
    self.exports_type = value;
  }

  pub fn clear_exports_type(&mut self) {
    self.exports_type = BuildMetaExportsType::Unset;
  }

  pub fn set_default_object(&mut self, value: BuildMetaDefaultObject) {
    self.default_object = Some(value);
  }

  pub fn set_side_effect_free(&mut self, value: bool) {
    self.side_effect_free = Some(value);
  }

  pub fn with_exports_type(mut self, value: BuildMetaExportsType) -> Self {
    self.set_exports_type(value);
    self
  }

  pub fn with_default_object(mut self, value: BuildMetaDefaultObject) -> Self {
    self.set_default_object(value);
    self
  }
}

impl RspackHash for BuildMetaExportsType {
  fn hash(&self, state: &mut RspackHasher) {
    if matches!(self, BuildMetaExportsType::Unset) {
      return;
    }
    self.as_str().hash(state);
  }
}

impl RspackHash for ExportsType {
  fn hash(&self, state: &mut RspackHasher) {
    self.as_str().hash(state);
  }
}

impl RspackHash for BuildMetaDefaultObject {
  fn hash(&self, state: &mut RspackHasher) {
    self.as_str().hash(state);
  }
}

impl RspackHash for ModuleArgument {
  fn hash(&self, state: &mut RspackHasher) {
    self.as_str().hash(state);
  }
}

impl RspackHash for ExportsArgument {
  fn hash(&self, state: &mut RspackHasher) {
    self.as_str().hash(state);
  }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FactoryMeta {
  pub side_effect_free: Option<bool>,
}

/// Lock-free, allocation-free atomic storage for [`FactoryMeta`].
///
/// Encoding:
/// - `0`: `None`
/// - `1`: `Some(FactoryMeta { side_effect_free: None })`
/// - `2`: `Some(FactoryMeta { side_effect_free: Some(false) })`
/// - `3`: `Some(FactoryMeta { side_effect_free: Some(true) })`
#[derive(Debug, Default)]
pub struct FactoryMetaStore(std::sync::atomic::AtomicU8);

impl FactoryMetaStore {
  #[inline]
  const fn encode(value: Option<FactoryMeta>) -> u8 {
    match value {
      None => 0,
      Some(FactoryMeta {
        side_effect_free: None,
      }) => 1,
      Some(FactoryMeta {
        side_effect_free: Some(false),
      }) => 2,
      Some(FactoryMeta {
        side_effect_free: Some(true),
      }) => 3,
    }
  }

  #[inline]
  const fn decode(raw: u8) -> Option<FactoryMeta> {
    match raw {
      1 => Some(FactoryMeta {
        side_effect_free: None,
      }),
      2 => Some(FactoryMeta {
        side_effect_free: Some(false),
      }),
      3 => Some(FactoryMeta {
        side_effect_free: Some(true),
      }),
      _ => None,
    }
  }

  #[inline]
  pub fn get(&self) -> Option<FactoryMeta> {
    Self::decode(self.0.load(std::sync::atomic::Ordering::Acquire))
  }

  #[inline]
  pub fn set(&self, value: Option<FactoryMeta>) {
    self
      .0
      .store(Self::encode(value), std::sync::atomic::Ordering::Release);
  }
}

impl From<Option<FactoryMeta>> for FactoryMetaStore {
  #[inline]
  fn from(value: Option<FactoryMeta>) -> Self {
    Self(std::sync::atomic::AtomicU8::new(Self::encode(value)))
  }
}

pub type ModuleIdentifier = Identifier;
pub type ResourceIdentifier = Identifier;

#[derive(Debug)]
pub struct ModuleCodeGenerationContext<'a> {
  pub compilation: &'a Compilation,
  pub runtime: Option<&'a RuntimeSpec>,
  pub concatenation_scope: Option<ConcatenationScope>,
  pub runtime_template: &'a mut ModuleCodeTemplate,
}

#[async_trait]
pub trait Module: Debug + Send + Sync + Any + AsAny + Diagnosable {
  /// Modules with the same identifier are considered the same module.
  fn identifier(&self) -> ModuleIdentifier;

  /// Defines what kind of module this is.
  fn module_type(&self) -> &ModuleType;

  /// Defines what kind of code generation results this module can generate.
  fn source_types(&self, module_graph: &ModuleGraph) -> &[SourceType];

  /// User readable identifier of the module.
  fn readable_identifier(&self, _context: &Context) -> Cow<'_, str>;

  /// The size of the original source, which will used as a parameter for code-splitting.
  fn size(&self, source_type: Option<&SourceType>) -> f64;

  /// The actual build of the module, which will be called by the `Compilation`.
  /// Build can also returns the dependencies of the module, which will be used by the `Compilation` to build the dependency graph.
  async fn build(
    self: Box<Self>,
    _build_context: Arc<BuildContext>,
    _compilation: Option<&Compilation>,
  ) -> Result<BoxModule>;

  fn factory_meta(&self) -> Option<FactoryMeta>;

  fn set_factory_meta(&self, factory_meta: FactoryMeta);

  fn build_result(&self) -> &ModuleBuildResultState;

  fn build_result_mut(&mut self) -> &mut ModuleBuildResultState;

  fn restore_build_result(&mut self, build_result: Arc<ModuleBuildResult>) {
    self.build_result_mut().set_built(build_result);
  }

  fn build_info(&self) -> &BuildInfo {
    self.build_result().build_info()
  }

  fn build_meta(&self) -> &BuildMeta {
    self.build_result().build_meta()
  }

  fn get_exports_argument(&self) -> ExportsArgument {
    self.build_info().exports_argument
  }

  fn get_module_argument(&self) -> ModuleArgument {
    self.build_info().module_argument
  }

  fn get_exports_type(
    &self,
    module_graph: &ModuleGraph,
    module_graph_cache: &ModuleGraphCacheArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
    strict: bool,
  ) -> ExportsType {
    let meta = self.build_meta();
    let resolve = || {
      get_exports_type_impl(
        self.identifier(),
        meta,
        module_graph,
        exports_info_artifact,
        strict,
      )
    };
    // Only non-strict dynamic exports need a graph lookup for __esModule.
    if !strict && matches!(meta.exports_type(), BuildMetaExportsType::Dynamic) {
      module_graph_cache.cached_dynamic_exports_type(self.identifier(), resolve)
    } else {
      resolve()
    }
  }

  fn get_strict_esm_module(&self) -> bool {
    self.build_meta().strict_esm_module()
  }

  /// The actual code generation of the module, which will be called by the `Compilation`.
  /// The code generation result should not be cached as it is implemented elsewhere to
  /// provide a universal cache mechanism (time to invalidate cache, etc.)
  ///
  /// Code generation will often iterate through every `source_types` given by the module
  /// to provide multiple code generation results for different `source_type`s.
  async fn code_generation(
    &self,
    _code_generation_context: &mut ModuleCodeGenerationContext,
  ) -> Result<CodeGenerationResultBuilder>;

  /// Name matched against bundle-splitting conditions.
  fn name_for_condition(&self) -> Option<Box<str>> {
    // Align with https://github.com/webpack/webpack/blob/8241da7f1e75c5581ba535d127fa66aeb9eb2ac8/lib/Module.js#L852
    None
  }

  /// Update hash for cgm.hash (chunk graph module hash)
  /// Different cgm code generation result should have different cgm.hash,
  /// so this also accept compilation (mainly chunk graph) and runtime as args.
  /// (Difference with `impl Hash for Module`: this is just a part for calculating cgm.hash, not for Module itself)
  async fn get_runtime_hash(
    &self,
    compilation: &Compilation,
    runtime: Option<&RuntimeSpec>,
  ) -> Result<RspackHashDigest>;

  fn lib_ident(&self, _options: LibIdentOptions) -> Option<Cow<'_, str>> {
    // Align with https://github.com/webpack/webpack/blob/4b4ca3bb53f36a5b8fc6bc1bd976ed7af161bd80/lib/Module.js#L845
    None
  }

  fn get_concatenation_bailout_reason(
    &self,
    _mg: &ModuleGraph,
    _cg: &ChunkGraph,
  ) -> Option<Cow<'static, str>> {
    Some(
      format!(
        "Module Concatenation is not implemented for {}",
        self.module_type()
      )
      .into(),
    )
  }

  /// Resolve options matched by module rules.
  /// e.g `javascript/esm` may have special resolving options like `fullySpecified`.
  /// `css` and `css/module` may have special resolving options like `preferRelative`.
  fn get_resolve_options(&self, _module_options: &ModuleOptions) -> Option<Arc<Resolve>> {
    None
  }

  fn get_context(&self) -> Option<&Context> {
    None
  }

  fn get_layer(&self) -> Option<&ModuleLayer> {
    None
  }

  fn chunk_condition(&self, _chunk_key: &ChunkUkey, _compilation: &Compilation) -> Option<bool> {
    None
  }

  fn get_side_effects_connection_state(
    &self,
    _module_graph: &ModuleGraph,
    _module_graph_cache: &ModuleGraphCacheArtifact,
    _side_effects_state_artifact: &SideEffectsStateArtifact,
    _module_chain: &mut SsoHashSet<ModuleIdentifier>,
    _connection_state_cache: &mut IdentifierMap<ConnectionState>,
  ) -> ConnectionState {
    ConnectionState::Active(true)
  }

  /// Returns whether this module participates in `ModuleBuildCache`, together with an optional
  /// cache validation token derived from build inputs not encoded in `identifier()`.
  fn build_cache_policy(&self, _options: &CompilerOptions) -> BuildCachePolicy {
    BuildCachePolicy::Enabled(None)
  }

  /// Returns whether this factory-created module must rebuild given the cached `context.build_result`.
  async fn need_build(&self, _context: &NeedBuildContext<'_>) -> Result<bool> {
    Ok(true)
  }

  /// Prepare module-specific validity data after `succeed_module` and module publication.
  async fn prepare_build_cache(
    &self,
    _file_system_info: &FileSystemInfo,
    _build_start_time: u64,
  ) -> Result<()> {
    Ok(())
  }

  /// Performs the synchronous rebuild decision used by incremental make.
  ///
  /// This preserves the pre-existing incremental-make behavior: it only checks
  /// cacheability, value dependencies, and build errors. Filesystem changes are
  /// handled separately by the make artifact. It is intentionally narrower than
  /// [`Module::need_build`] and must not be used as the general rebuild check.
  fn need_build_for_incremental(&self, value_cache_version: &ValueCacheVersions) -> bool {
    let build_info = self.build_info();
    !build_info.cacheable
      || build_info.has_value_dependency_diff(value_cache_version)
      || self.diagnostics().iter().any(|item| item.is_error())
  }

  fn need_id(&self) -> bool {
    true
  }
}

fn get_exports_type_impl(
  identifier: ModuleIdentifier,
  build_meta: &BuildMeta,
  mg: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
  strict: bool,
) -> ExportsType {
  let export_type = build_meta.exports_type();
  let default_object = build_meta.default_object();
  match export_type {
    BuildMetaExportsType::Flagged => {
      if strict {
        ExportsType::DefaultWithNamed
      } else {
        ExportsType::Namespace
      }
    }
    BuildMetaExportsType::Namespace => ExportsType::Namespace,
    BuildMetaExportsType::Default => match default_object {
      BuildMetaDefaultObject::Redirect => ExportsType::DefaultWithNamed,
      BuildMetaDefaultObject::RedirectWarn => {
        if strict {
          ExportsType::DefaultOnly
        } else {
          ExportsType::DefaultWithNamed
        }
      }
      BuildMetaDefaultObject::False => ExportsType::DefaultOnly,
    },
    BuildMetaExportsType::Dynamic => {
      if strict {
        ExportsType::DefaultWithNamed
      } else {
        fn handle_default(default_object: BuildMetaDefaultObject) -> ExportsType {
          match default_object {
            BuildMetaDefaultObject::Redirect => ExportsType::DefaultWithNamed,
            BuildMetaDefaultObject::RedirectWarn => ExportsType::DefaultWithNamed,
            _ => ExportsType::DefaultOnly,
          }
        }

        let name = Atom::from("__esModule");
        let exports_info = exports_info_artifact.get_exports_info_optional(&identifier);
        if let Some(export_info) = exports_info.as_ref().map(|info| {
          info
            .as_data(exports_info_artifact)
            .get_read_only_export_info(&name)
        }) {
          if matches!(export_info.provided(), Some(ExportProvided::NotProvided)) {
            handle_default(default_object)
          } else {
            let Some(GetTargetResult::Target(target)) =
              get_target(export_info, mg, exports_info_artifact, &|_| true)
            else {
              return ExportsType::Dynamic;
            };
            if target
              .export
              .and_then(|t| {
                if t.len() == 1 {
                  t.first().cloned()
                } else {
                  None
                }
              })
              .is_some_and(|v| v == "__esModule")
            {
              let Some(target_exports_type) = mg
                .module_by_identifier(&target.module)
                .map(|m| m.build_meta().exports_type())
              else {
                return ExportsType::Dynamic;
              };
              match target_exports_type {
                BuildMetaExportsType::Flagged | BuildMetaExportsType::Namespace => {
                  ExportsType::Namespace
                }
                BuildMetaExportsType::Default => handle_default(default_object),
                _ => ExportsType::Dynamic,
              }
            } else {
              ExportsType::Dynamic
            }
          }
        } else {
          ExportsType::DefaultWithNamed
        }
      }
    }
    // align to undefined
    BuildMetaExportsType::Unset => {
      if strict {
        ExportsType::DefaultWithNamed
      } else {
        ExportsType::Dynamic
      }
    }
  }
}

pub fn module_update_hash(
  module: &dyn Module,
  hasher: &mut RspackHasher,
  compilation: &Compilation,
  runtime: Option<&RuntimeSpec>,
) {
  let chunk_graph = &compilation.build_chunk_graph_artifact.chunk_graph;
  write_u64_hex(
    chunk_graph.get_module_graph_hash(module, compilation, runtime),
    hasher,
  );
  for dep in &module.build_result().presentational_dependencies {
    dep.update_hash(hasher, compilation, runtime);
  }
  dependencies_block_update_hash(
    module.get_dependencies(),
    module.get_blocks(),
    hasher,
    compilation,
    runtime,
  );
}

pub trait ModuleExt {
  fn boxed(self) -> BoxModule;
}

impl<T: Module> ModuleExt for T {
  fn boxed(self) -> BoxModule {
    BoxModule(Box::new(self))
  }
}

/// A newtype wrapper around `Box<dyn Module>` for improved type safety.
#[repr(transparent)]
pub struct BoxModule(Box<dyn Module>);

/// A built module shared by the module graph. After publication, the executor
/// merges imported assets and the module build cache initializes the snapshot.
#[derive(Debug, Clone)]
#[repr(transparent)]
pub struct ModuleRef(Arc<dyn Module>);

impl std::ops::Deref for ModuleRef {
  type Target = dyn Module;

  fn deref(&self) -> &Self::Target {
    self.0.as_ref()
  }
}

impl AsRef<dyn Module> for ModuleRef {
  fn as_ref(&self) -> &dyn Module {
    self.0.as_ref()
  }
}

impl BoxModule {
  /// Create a new BoxModule from a boxed Module trait object.
  pub fn new(module: Box<dyn Module>) -> Self {
    BoxModule(module)
  }

  pub async fn build(
    self,
    build_context: Arc<BuildContext>,
    compilation: Option<&Compilation>,
  ) -> Result<BoxModule> {
    self.0.build(build_context, compilation).await
  }

  pub fn finish(mut self) -> ModuleRef {
    self.build_result_mut().finish();
    ModuleRef(Arc::from(self.0))
  }
}

impl std::ops::Deref for BoxModule {
  type Target = Box<dyn Module>;

  fn deref(&self) -> &Self::Target {
    &self.0
  }
}

impl std::ops::DerefMut for BoxModule {
  fn deref_mut(&mut self) -> &mut Self::Target {
    &mut self.0
  }
}

impl From<Box<dyn Module>> for BoxModule {
  fn from(inner: Box<dyn Module>) -> Self {
    BoxModule(inner)
  }
}

impl AsRef<dyn Module> for BoxModule {
  fn as_ref(&self) -> &dyn Module {
    self.0.as_ref()
  }
}

impl AsMut<dyn Module> for BoxModule {
  fn as_mut(&mut self) -> &mut dyn Module {
    self.0.as_mut()
  }
}

impl Debug for BoxModule {
  fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
    self.0.fmt(f)
  }
}

impl dyn Module {
  pub fn downcast_ref<T: Module>(&self) -> Option<&T> {
    self.as_any().downcast_ref::<T>()
  }

  pub fn downcast_mut<T: Module>(&mut self) -> Option<&mut T> {
    self.as_any_mut().downcast_mut::<T>()
  }

  pub fn is<T: Module>(&self) -> bool {
    self.as_any().is::<T>()
  }
}

#[macro_export]
macro_rules! impl_module_state {
  () => {
    fn factory_meta(&self) -> Option<$crate::FactoryMeta> {
      self.factory_meta.get()
    }

    fn set_factory_meta(&self, v: $crate::FactoryMeta) {
      self.factory_meta.set(Some(v));
    }

    fn build_result(&self) -> &$crate::ModuleBuildResultState {
      &self.build_result
    }

    fn build_result_mut(&mut self) -> &mut $crate::ModuleBuildResultState {
      &mut self.build_result
    }
  };
}

pub struct LibIdentOptions<'me> {
  pub context: &'me str,
}

#[cfg(test)]
mod test {
  use std::{borrow::Cow, sync::Arc};

  use rspack_collections::Identifier;
  use rspack_error::{Result, impl_empty_diagnosable_trait};
  use rspack_hash::RspackHashDigest;

  use super::{BoxModule, Module};
  use crate::{
    BuildContext, CodeGenerationResultBuilder, Compilation, Context, ModuleCodeGenerationContext,
    ModuleExt, ModuleGraph, ModuleType, RuntimeSpec, SourceType,
  };

  #[derive(Debug)]
  struct RawModule(String);

  #[derive(Debug)]
  struct ExternalModule(String);

  macro_rules! impl_noop_trait_module_type {
    ($ident: ident) => {
      impl_empty_diagnosable_trait!($ident);

      #[::async_trait::async_trait]
      impl Module for $ident {
        fn identifier(&self) -> Identifier {
          self.0.clone().into()
        }

        fn module_type(&self) -> &ModuleType {
          unreachable!()
        }

        fn source_types(&self, _module_graph: &ModuleGraph) -> &[SourceType] {
          unreachable!()
        }

        fn size(&self, _source_type: Option<&SourceType>) -> f64 {
          unreachable!()
        }

        fn readable_identifier(&self, _context: &Context) -> Cow<'_, str> {
          self.0.clone().into()
        }

        async fn build(
          self: Box<Self>,
          _build_context: Arc<BuildContext>,
          _compilation: Option<&Compilation>,
        ) -> Result<BoxModule> {
          unreachable!()
        }

        async fn get_runtime_hash(
          &self,
          _compilation: &Compilation,
          _runtime: Option<&RuntimeSpec>,
        ) -> Result<RspackHashDigest> {
          unreachable!()
        }

        async fn code_generation(
          &self,
          _code_generation_context: &mut ModuleCodeGenerationContext,
        ) -> Result<CodeGenerationResultBuilder> {
          unreachable!()
        }

        fn factory_meta(&self) -> Option<crate::FactoryMeta> {
          unreachable!()
        }

        fn set_factory_meta(&self, _: crate::FactoryMeta) {
          unreachable!()
        }

        fn build_result(&self) -> &crate::ModuleBuildResultState {
          unreachable!()
        }

        fn build_result_mut(&mut self) -> &mut crate::ModuleBuildResultState {
          unreachable!()
        }
      }
    };
  }

  impl_noop_trait_module_type!(RawModule);
  impl_noop_trait_module_type!(ExternalModule);

  #[test]
  fn should_downcast_successfully() {
    let a: BoxModule = ExternalModule(String::from("a")).boxed();
    let b: BoxModule = RawModule(String::from("a")).boxed();

    assert!(a.is::<ExternalModule>());
    assert!(b.is::<RawModule>());
    assert!(a.downcast_ref::<ExternalModule>().is_some());
    assert!(b.downcast_ref::<RawModule>().is_some());

    let a = a.as_ref();
    let b = b.as_ref();
    assert!(a.is::<ExternalModule>());
    assert!(b.is::<RawModule>());
    assert!(a.downcast_ref::<ExternalModule>().is_some());
    assert!(b.downcast_ref::<RawModule>().is_some());
  }
}
