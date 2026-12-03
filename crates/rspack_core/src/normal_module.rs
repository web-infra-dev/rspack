use std::{
  borrow::Cow,
  sync::{
    Arc, OnceLock,
    atomic::{AtomicUsize, Ordering},
  },
};

use derive_more::Debug;
use rspack_cacheable::{
  cacheable, cacheable_dyn,
  with::{As, AsInner, AsOption, AsPreset},
};
use rspack_collections::{Identifiable, IdentifierMap, IdentifierSet};
use rspack_error::{Diagnosable, Diagnostic, Result, error};
use rspack_fs::ReadableFileSystem;
use rspack_hash::{RspackHash, RspackHashDigest, RspackHasher};
use rspack_hook::define_hook;
use rspack_loader_runner::{Content, LoaderContext, LoaderMetadataList, ResourceData, run_loaders};
use rspack_sources::{
  BoxSource, CachedSource, OriginalSource, RawBufferSource, RawStringSource, SourceExt, SourceMap,
  SourceMapSource, WithoutOriginalOptions,
};
use rspack_util::source_map::{ModuleSourceMapConfig, SourceMapKind};
use serde_json::json;
use tracing::{Instrument, info_span};

use crate::{
  BoxLoader, BuildContext, BuildInfo, BuildMeta, ChunkGraph, CodeGenerationResultBuilder,
  Compilation, ConnectionState, Context, DependenciesBlock, DependenciesBlockData,
  DependencyCodeGenerationRef, DependencyId, EMPTY_DEPENDENCIES_BLOCK, FactoryMeta,
  FactoryMetaStore, FreezeLock, GenerateContext, GeneratorOptions, ImportPhase, LibIdentOptions,
  MatchResourceStore, Module, ModuleCodeGenerationContext, ModuleGraph, ModuleGraphCacheArtifact,
  ModuleIdentifier, ModuleLayer, ModuleOptions, ModuleRuleEffectIndices, ModuleType,
  NeedBuildContext, OptimizationBailoutItem, OutputOptions, ParseContext, ParseResult,
  ParserAndGenerator, ParserOptions, Resolve, RspackLoaderRunnerPlugin, RunnerContext,
  RuntimeGlobals, RuntimeSpec, SideEffectsStateArtifact, SnapshotValidationResult, SourceType,
  ValueCacheVersions, contextify, contextify_source_map, contextify_source_url,
  diagnostics::ModuleBuildError,
  get_context, module_analyzed_side_effect_free, module_declared_side_effect_free,
  module_update_hash,
  new_cache::{FileSystemInfo, Snapshot},
  utils::{SourceSizeCache, SourceSizeCacheSerde},
};

#[cacheable]
#[derive(Debug, Clone)]
pub enum ModuleIssuer {
  Unset,
  None,
  Some(ModuleIdentifier),
}

impl ModuleIssuer {
  pub fn from_identifier(identifier: Option<ModuleIdentifier>) -> Self {
    match identifier {
      Some(id) => Self::Some(id),
      None => Self::None,
    }
  }

  pub fn identifier(&self) -> Option<&ModuleIdentifier> {
    match self {
      ModuleIssuer::Some(id) => Some(id),
      _ => None,
    }
  }

  pub fn get_module<'a>(&self, module_graph: &'a ModuleGraph) -> Option<&'a crate::ModuleRef> {
    if let Some(id) = self.identifier()
      && let Some(module) = module_graph.module_by_identifier(id)
    {
      Some(module)
    } else {
      None
    }
  }
}

define_hook!(NormalModuleReadResource: SeriesBail(resource_data: &ResourceData, fs: &Arc<dyn ReadableFileSystem>) -> Content,tracing=false);
define_hook!(NormalModuleLoader: Series(loader_context: &mut LoaderContext<RunnerContext>),tracing=false);
define_hook!(NormalModuleLoaderStartYielding: Series(loader_context: &mut LoaderContext<RunnerContext>),tracing=false);
define_hook!(NormalModuleBeforeLoaders: Series(module: &NormalModule),tracing=false);

#[derive(Debug, Default)]
pub struct NormalModuleHooks {
  pub read_resource: NormalModuleReadResourceHook,
  pub loader: NormalModuleLoaderHook,
  pub loader_yield: NormalModuleLoaderStartYieldingHook,
  pub before_loaders: NormalModuleBeforeLoadersHook,
}

#[cacheable]
#[derive(Debug, Default)]
struct NormalModuleBuiltState {
  dependencies_block: DependenciesBlockData,
  #[cacheable(with=AsOption<AsPreset>)]
  source: Option<BoxSource>,
  diagnostics: Vec<Diagnostic>,
  /// Index of the first diagnostic that prevented the module from building.
  error: Option<usize>,
  code_generation_dependencies: Option<Vec<DependencyId>>,
  presentational_dependencies: Option<Vec<DependencyCodeGenerationRef>>,
  parsed: bool,
}

#[cacheable]
#[derive(Debug)]
pub struct NormalModule {
  id: ModuleIdentifier,
  /// Context of this module
  context: Context,
  /// Request with loaders from config
  /// Omitted when identical to the interned module identifier.
  request: Option<Box<str>>,
  /// Request intended by user (without loaders from config)
  /// Omitted when identical to the resolved resource.
  user_request: Option<Box<str>>,
  /// Request without resolving
  raw_request: Box<str>,
  /// The resolved module type of a module
  module_type: ModuleType,
  /// Layer of the module
  layer: Option<ModuleLayer>,
  /// Affiliated parser and generator to the module type
  parser_and_generator: Box<dyn ParserAndGenerator>,
  /// Resource matched with inline match resource, (`!=!` syntax)
  match_resource: MatchResourceStore,
  /// Resource data (path, query, fragment etc.)
  resource_data: Arc<ResourceData>,
  /// Loaders for the module
  #[debug(skip)]
  loaders: Vec<BoxLoader>,
  loader_metadata: Option<LoaderMetadataList>,

  /// Matched rule effects used to resolve parser, generator, and resolve options.
  effect_indices: ModuleRuleEffectIndices,
  /// enable/disable extracting source map
  extract_source_map: Option<bool>,

  #[allow(unused)]
  debug_id: usize,
  #[cacheable(with=As<SourceSizeCacheSerde>)]
  cached_source_sizes: SourceSizeCache,

  factory_meta: FactoryMetaStore,
  #[cacheable(with=AsInner)]
  built_state: OnceLock<NormalModuleBuiltState>,
  build_info: FreezeLock<BuildInfo>,
  build_meta: FreezeLock<BuildMeta>,
  source_map_kind: SourceMapKind,
  /// A seal-stage override, excluded from reusable build state.
  #[cacheable(with=rspack_cacheable::with::Skip)]
  asset_filename_override: std::sync::RwLock<Option<crate::Filename>>,
}

static DEBUG_ID: AtomicUsize = AtomicUsize::new(1);

impl NormalModule {
  pub(crate) fn restore_build_meta(&self, build_meta: crate::SharedBuildMeta) {
    self.build_meta.freeze_with(build_meta);
  }

  fn create_id<'request>(
    module_type: &ModuleType,
    layer: Option<&ModuleLayer>,
    request: &'request str,
    phase: ImportPhase,
  ) -> Cow<'request, str> {
    if matches!(module_type, ModuleType::WasmAsync) {
      let mut id = format!("{module_type}|{request}|{}", phase.as_str());
      if let Some(layer) = layer {
        id.push('|');
        id.push_str(layer);
      }
      id.into()
    } else if let Some(layer) = layer {
      format!("{module_type}|{request}|{layer}").into()
    } else if *module_type == ModuleType::JsAuto {
      request.into()
    } else {
      format!("{module_type}|{request}").into()
    }
  }

  #[allow(clippy::too_many_arguments)]
  pub fn new(
    request: String,
    user_request: String,
    raw_request: String,
    module_type: impl Into<ModuleType>,
    layer: Option<ModuleLayer>,
    parser_and_generator: Box<dyn ParserAndGenerator>,
    effect_indices: ModuleRuleEffectIndices,
    match_resource: Option<ResourceData>,
    resource_data: Arc<ResourceData>,
    loaders: Vec<BoxLoader>,
    loader_metadata: Option<LoaderMetadataList>,
    context: Option<Context>,
    extract_source_map: Option<bool>,
    import_phase: ImportPhase,
  ) -> Self {
    let module_type = module_type.into();
    let id = ModuleIdentifier::from(
      Self::create_id(&module_type, layer.as_ref(), &request, import_phase).as_ref(),
    );
    let request = (request != id.as_str()).then(|| request.into_boxed_str());
    let user_request =
      (user_request != resource_data.resource()).then(|| user_request.into_boxed_str());
    let build_info = BuildInfo {
      import_phase,
      ..Default::default()
    };
    Self {
      id,
      context: context.unwrap_or_else(|| get_context(&resource_data)),
      request,
      user_request,
      raw_request: raw_request.into_boxed_str(),
      module_type,
      layer,
      parser_and_generator,
      effect_indices,
      match_resource: match_resource.into(),
      resource_data,
      loaders,
      loader_metadata,
      debug_id: DEBUG_ID.fetch_add(1, Ordering::Relaxed),
      extract_source_map,

      cached_source_sizes: SourceSizeCache::default(),
      factory_meta: Default::default(),
      asset_filename_override: Default::default(),
      built_state: OnceLock::new(),
      build_info: build_info.into(),
      build_meta: Default::default(),
      source_map_kind: Default::default(),
    }
  }

  pub fn id(&self) -> ModuleIdentifier {
    self.id
  }

  pub fn match_resource(&self) -> Option<Arc<ResourceData>> {
    self.match_resource.get()
  }

  pub fn set_match_resource(&self, match_resource: Option<ResourceData>) {
    self.match_resource.set(match_resource.map(Arc::new));
  }

  pub fn update_build_info<R>(&self, f: impl FnOnce(&mut BuildInfo) -> R) -> R {
    self
      .build_info
      .try_update(f)
      .expect("build_info is already frozen")
  }

  pub fn resource_resolved_data(&self) -> &Arc<ResourceData> {
    &self.resource_data
  }

  pub fn request(&self) -> &str {
    self.request.as_deref().unwrap_or_else(|| self.id.as_str())
  }

  pub fn user_request(&self) -> &str {
    self
      .user_request
      .as_deref()
      .unwrap_or_else(|| self.resource_data.resource())
  }

  pub fn raw_request(&self) -> &str {
    &self.raw_request
  }

  pub fn loaders(&self) -> &[BoxLoader] {
    &self.loaders
  }

  pub fn error(&self) -> Option<&Diagnostic> {
    self
      .built_state
      .get()
      .and_then(|state| state.error.map(|index| &state.diagnostics[index]))
  }

  fn finish_build(&self, state: NormalModuleBuiltState, output_options: &OutputOptions) {
    self
      .built_state
      .set(state)
      .expect("NormalModule::build must only be called once");
    let hash = self.init_build_hash(output_options, &self.build_meta.read());
    self.build_info.update(|build_info| {
      build_info.hash = Some(hash);
    });
  }

  pub fn parser_and_generator(&self) -> &dyn ParserAndGenerator {
    &*self.parser_and_generator
  }

  #[tracing::instrument(
    "NormalModule:build_hash", skip_all,fields(
      resource = self.resource_data.resource()
    )
  )]
  fn init_build_hash(
    &self,
    output_options: &OutputOptions,
    build_meta: &BuildMeta,
  ) -> RspackHashDigest {
    let mut hasher = RspackHasher::from(output_options);
    "source".hash(&mut hasher);
    if let Some(error) = self.error() {
      error.message.hash(&mut hasher);
    } else if let Some(s) = self.source() {
      std::hash::Hash::hash(s, &mut hasher);
    }
    "meta".hash(&mut hasher);
    build_meta.hash(&mut hasher);
    hasher.digest(&output_options.hash_digest)
  }

  pub fn get_parser_options(&self, module_options: &ModuleOptions) -> Option<Arc<ParserOptions>> {
    module_options
      .get_rule_options(&self.effect_indices, self.module_type)
      .parser
      .clone()
  }

  pub fn get_generator_options(
    &self,
    module_options: &ModuleOptions,
  ) -> Option<Arc<GeneratorOptions>> {
    module_options
      .get_rule_options(&self.effect_indices, self.module_type)
      .generator
      .clone()
  }

  pub fn asset_filename_override(&self) -> Option<crate::Filename> {
    self
      .asset_filename_override
      .read()
      .expect("asset filename lock poisoned")
      .clone()
  }

  pub fn set_asset_filename_override(&self, filename: crate::Filename) {
    *self
      .asset_filename_override
      .write()
      .expect("asset filename lock poisoned") = Some(filename);
  }

  async fn create_cache_snapshot(
    &self,
    file_system_info: &FileSystemInfo,
    build_start_time: u64,
  ) -> Result<Option<Snapshot>> {
    if !self.build_info.read().cacheable || self.error().is_some() {
      return Ok(None);
    }

    let build_info = self.build_info.read();
    Ok(Some(
      file_system_info
        .create_snapshot(
          Some(build_start_time),
          &build_info.dependencies.file,
          &build_info.dependencies.context,
          &build_info.dependencies.missing,
          file_system_info.module_strategy(),
        )
        .await?,
    ))
  }
}

impl Identifiable for NormalModule {
  #[inline]
  fn identifier(&self) -> ModuleIdentifier {
    self.id
  }
}

impl DependenciesBlock for NormalModule {
  fn dependencies_block(&self) -> &DependenciesBlockData {
    self
      .built_state
      .get()
      .map_or(&EMPTY_DEPENDENCIES_BLOCK, |state| &state.dependencies_block)
  }
}

#[cacheable_dyn]
#[async_trait::async_trait]
impl Module for NormalModule {
  fn module_type(&self) -> &ModuleType {
    &self.module_type
  }

  fn source_types(&self, module_graph: &ModuleGraph) -> &[SourceType] {
    self.parser_and_generator.source_types(self, module_graph)
  }

  fn source(&self) -> Option<&BoxSource> {
    self
      .built_state
      .get()
      .and_then(|state| state.source.as_ref())
  }

  fn readable_identifier(&self, context: &Context) -> Cow<'_, str> {
    Cow::Owned(context.shorten(self.user_request()))
  }

  fn size(&self, source_type: Option<&SourceType>) -> f64 {
    if let Some(source_type) = source_type {
      // Fast-path: lock-free builtin slots / tiny fallback map for custom source types.
      if let Some(size) = self.cached_source_sizes.get(source_type) {
        return size;
      }

      let size = f64::max(1.0, self.parser_and_generator.size(self, Some(source_type)));
      self.cached_source_sizes.get_or_insert(source_type, size)
    } else {
      f64::max(1.0, self.parser_and_generator.size(self, source_type))
    }
  }

  fn need_build_for_incremental(&self, value_cache_version: &ValueCacheVersions) -> bool {
    let build_info = self.build_info.read();
    !build_info.cacheable
      || value_cache_version.has_diff(&build_info.value_dependencies)
      || self.error().is_some()
  }

  async fn need_build(&self, context: &NeedBuildContext<'_>) -> Result<bool> {
    if context.force_build || self.error().is_some() {
      return Ok(true);
    }

    let Some(build_info) = self.build_info.frozen() else {
      return Ok(true);
    };
    if !build_info.cacheable {
      return Ok(true);
    }

    let Some(snapshot) = &build_info.snapshot else {
      return Ok(true);
    };

    if context
      .value_cache_versions
      .has_diff(&build_info.value_dependencies)
    {
      return Ok(true);
    }

    Ok(matches!(
      context
        .file_system_info
        .check_snapshot_valid(snapshot)
        .await?,
      SnapshotValidationResult::Invalid { .. }
    ))
  }

  async fn prepare_for_cache(
    &self,
    file_system_info: &FileSystemInfo,
    build_start_time: u64,
  ) -> Result<()> {
    let snapshot = self
      .create_cache_snapshot(file_system_info, build_start_time)
      .await?;
    self
      .build_info
      .update(|build_info| build_info.snapshot = snapshot);
    Ok(())
  }

  #[tracing::instrument("NormalModule:build", skip_all, fields(
    perfetto.track_name = "Module Build",
    perfetto.process_name = "Rspack Build Detail",
    module.resource = self.resource_resolved_data().resource(),
    module.identifier = self.identifier().as_str(),
    module.loaders = ?self.loaders.iter().map(|l| l.identifier().as_str()).collect::<Vec<_>>())
  )]
  async fn build(
    self: Arc<Self>,
    build_context: Arc<BuildContext>,
    _compilation: Option<&Compilation>,
  ) -> Result<()> {
    let mut diagnostics = Vec::new();
    self.build_info.update(|build_info| {
      build_info.snapshot = None;
      build_info.optimization_bailouts.clear();
    });

    let no_parse = if let Some(no_parse) = build_context.compiler_options.module.no_parse.as_ref() {
      no_parse.try_match(self.request()).await?
    } else {
      false
    };

    build_context
      .plugin_driver
      .normal_module_hooks
      .before_loaders
      .call(&self)
      .await?;

    let plugin = Arc::new(RspackLoaderRunnerPlugin {
      plugin_driver: build_context.plugin_driver.clone(),
      extract_source_map: self.extract_source_map,
    });

    let compiler_id = build_context.compiler_id;
    let compilation_id = build_context.compilation_id;
    let compiler_options = build_context.compiler_options.clone();
    let resolver_factory = build_context.resolver_factory.clone();
    let fs = build_context.fs.clone();
    let loader_cache = build_context.loader_cache.upgrade();
    let (loader_result, err) = run_loaders(
      self.loaders.clone(),
      self.loader_metadata.clone(),
      self.resource_data.clone(),
      Some(plugin.clone()),
      RunnerContext {
        compiler_id,
        compilation_id,
        options: compiler_options,
        fs: fs.clone(),
        loader_cache,
        loader_build_dependencies_cache: build_context.loader_build_dependencies_cache.clone(),
        loader_cache_counters: build_context.loader_cache_counters.clone(),
        file_system_info: build_context.file_system_info.clone(),
        resolver_factory,
        source_map_kind: self.source_map_kind.clone(),
        module: self.clone(),
      },
      fs,
    )
    .instrument(info_span!("NormalModule:run_loaders",))
    .await;
    diagnostics.extend(loader_result.diagnostics);

    if let Some(err) = err {
      self.build_info.update(|build_info| {
        build_info.cacheable = loader_result.cacheable;
        build_info.dependencies = loader_result.dependencies;
      });

      let current_loader = loader_result.current_loader.map(|current_loader| {
        contextify(
          build_context.compiler_options.context.as_path(),
          current_loader.as_str(),
        )
      });
      let diagnostic = Diagnostic::from(rspack_error::Error::from(ModuleBuildError::new(
        err,
        current_loader,
      )));
      let error_index = diagnostics.len();
      diagnostics.push(diagnostic);
      self.build_meta.update(|build_meta| {
        *build_meta = Default::default();
      });
      self.finish_build(
        NormalModuleBuiltState {
          diagnostics,
          error: Some(error_index),
          parsed: true,
          ..Default::default()
        },
        &build_context.compiler_options.output,
      );
      return Ok(());
    };

    let generator_options = self.get_generator_options(&build_context.compiler_options.module);
    let is_binary = generator_options
      .as_deref()
      .and_then(|g| match g {
        GeneratorOptions::Asset(g) => g.binary,
        GeneratorOptions::AssetInline(g) => g.binary,
        GeneratorOptions::AssetResource(g) => g.binary,
        _ => None,
      })
      .unwrap_or_else(|| self.module_type.is_binary());

    let content = if is_binary {
      Content::Buffer(loader_result.content.into_bytes())
    } else {
      Content::String(loader_result.content.into_string_lossy())
    };
    let source = self.create_source(
      build_context.compiler_options.context.as_str(),
      content,
      loader_result.source_map.map(|source_map| *source_map),
    )?;

    self.build_info.update(|build_info| {
      build_info.cacheable = loader_result.cacheable;
      build_info.dependencies = loader_result.dependencies;
    });

    if no_parse {
      self.finish_build(
        NormalModuleBuiltState {
          source: Some(source),
          diagnostics,
          code_generation_dependencies: Some(Vec::new()),
          presentational_dependencies: Some(Vec::new()),
          parsed: false,
          ..Default::default()
        },
        &build_context.compiler_options.output,
      );

      return Ok(());
    }

    let parser_options = self.get_parser_options(&build_context.compiler_options.module);
    let factory_meta = self.factory_meta.get();
    let match_resource = self.match_resource();
    let mut parse_build_info = self
      .build_info
      .try_update(std::mem::take)
      .unwrap_or_default();
    let mut parse_build_meta = self
      .build_meta
      .try_update(std::mem::take)
      .unwrap_or_default();
    let parse_result = self
      .parser_and_generator
      .parse(ParseContext {
        source: source.clone(),
        module_context: &self.context,
        module_identifier: self.id,
        module_parser_options: parser_options.as_deref(),
        module_generator_options: generator_options.as_deref(),
        module_type: &self.module_type,
        module_layer: self.layer.as_ref(),
        module_user_request: self
          .user_request
          .as_deref()
          .unwrap_or_else(|| self.resource_data.resource()),
        module_match_resource: match_resource.as_deref(),
        module_source_map_kind: self.source_map_kind.clone(),
        loaders: &self.loaders,
        resource_data: &self.resource_data,
        compiler_options: &build_context.compiler_options,
        value_cache_versions: &build_context.value_cache_versions,
        additional_data: loader_result.additional_data,
        factory_meta: factory_meta.as_deref(),
        build_info: &mut parse_build_info,
        build_meta: &mut parse_build_meta,
        parse_meta: loader_result.parse_meta,
        runtime_template: &build_context.runtime_template,
      })
      .await;
    self.build_info.update(|build_info| {
      let concurrent_assets = std::mem::take(&mut build_info.assets);
      let concurrent_extras = std::mem::take(&mut build_info.extras);
      *build_info = parse_build_info;
      build_info.assets.extend(concurrent_assets);
      build_info.extras.extend(concurrent_extras);
    });
    self.build_meta.update(|build_meta| {
      *build_meta = parse_build_meta;
    });
    let (
      ParseResult {
        source,
        dependencies,
        blocks,
        mut presentational_dependencies,
        code_generation_dependencies,
        side_effects_bailout,
      },
      parse_diagnostics,
    ) = parse_result?.split_into_parts();
    let diagnostics_start = diagnostics.len();
    diagnostics.extend(parse_diagnostics);
    for i in diagnostics_start..diagnostics.len() {
      if diagnostics[i].is_error() {
        self.build_meta.update(|build_meta| {
          *build_meta = Default::default();
        });
        self.finish_build(
          NormalModuleBuiltState {
            source: Some(source),
            diagnostics,
            error: Some(i),
            parsed: true,
            ..Default::default()
          },
          &build_context.compiler_options.output,
        );
        return Ok(());
      }
    }
    if let Some(side_effects_bailout) = side_effects_bailout {
      let short_id = self
        .readable_identifier(&build_context.compiler_options.context)
        .to_string();
      self.build_info.update(|build_info| {
        build_info
          .optimization_bailouts
          .push(OptimizationBailoutItem::SideEffects {
            node_type: side_effects_bailout.ty,
            loc: side_effects_bailout.msg,
            short_id,
          });
      });
    }
    // Only side effects used in code_generate can stay here
    // Other side effects should be set outside use_cache
    presentational_dependencies.shrink_to_fit();
    self.finish_build(
      NormalModuleBuiltState {
        dependencies_block: DependenciesBlockData::new(
          dependencies.into_iter().map(Into::into).collect(),
          blocks.into_iter().map(Into::into).collect(),
        ),
        source: Some(source),
        diagnostics,
        error: None,
        code_generation_dependencies: Some(code_generation_dependencies),
        presentational_dependencies: Some(presentational_dependencies),
        parsed: true,
      },
      &build_context.compiler_options.output,
    );
    Ok(())
  }

  // #[tracing::instrument("NormalModule::code_generation", skip_all, fields(identifier = ?self.identifier()))]
  async fn code_generation(
    &self,
    code_generation_context: &mut ModuleCodeGenerationContext,
  ) -> Result<CodeGenerationResultBuilder> {
    let ModuleCodeGenerationContext {
      compilation,
      runtime,
      concatenation_scope,
      runtime_template,
      module,
    } = code_generation_context;

    if let Some(error) = self.error() {
      let mut code_generation_result = CodeGenerationResultBuilder::default();
      let module_graph = compilation.get_module_graph();

      // If the module build failed and the module is able to emit JavaScript source,
      // we should emit an error message to the runtime, otherwise we do nothing.
      if self
        .source_types(module_graph)
        .contains(&SourceType::JavaScript)
      {
        let error = error.render_report(compilation.options.stats.colors)?;
        code_generation_result.add(
          SourceType::JavaScript,
          RawStringSource::from(format!("throw new Error({});\n", json!(error))).boxed(),
        );
      }
      return Ok(code_generation_result);
    }
    let Some(built_state) = self.built_state.get() else {
      return Err(error!(
        "Failed to generate code because ast or source is not set for module {}",
        self.request()
      ));
    };
    let Some(source) = &built_state.source else {
      return Err(error!(
        "Failed to generate code because ast or source is not set for module {}",
        self.request()
      ));
    };

    let mut code_generation_result = CodeGenerationResultBuilder::default();
    if !built_state.parsed {
      runtime_template
        .runtime_requirements_mut()
        .insert(RuntimeGlobals::MODULE | RuntimeGlobals::EXPORTS | RuntimeGlobals::THIS_AS_EXPORTS);
    }

    let module_graph = compilation.get_module_graph();
    let parser_options = self.get_parser_options(&compilation.options.module);
    let generator_options = self.get_generator_options(&compilation.options.module);
    for source_type in self.source_types(module_graph) {
      let in_concatenation = concatenation_scope.is_some();
      let generation_result = self
        .parser_and_generator
        .generate(
          source,
          self,
          &mut GenerateContext {
            compilation,
            runtime_template,
            data: code_generation_result.data_mut(),
            requested_source_type: *source_type,
            module_parser_options: parser_options.as_deref(),
            module_generator_options: generator_options.as_deref(),
            runtime: *runtime,
            concatenation_scope: concatenation_scope.as_mut(),
            module: *module,
          },
        )
        .await?;
      if in_concatenation {
        code_generation_result.add(*source_type, generation_result);
      } else {
        code_generation_result.add(*source_type, CachedSource::new(generation_result).boxed());
      }
    }
    Ok(code_generation_result)
  }

  async fn get_runtime_hash(
    &self,
    compilation: &Compilation,
    runtime: Option<&RuntimeSpec>,
  ) -> Result<RspackHashDigest> {
    let mut hasher = RspackHasher::from(&compilation.options.output);
    self.build_info.read().hash.hash(&mut hasher);
    // For built failed NormalModule, hash will be calculated by build_info.hash, which contains error message
    if self.source().is_some() && self.parser_and_generator.has_runtime_hash() {
      let runtime_hash = self
        .parser_and_generator
        .get_runtime_hash(self, compilation, runtime)
        .await?;
      runtime_hash.hash(&mut hasher);
    }
    module_update_hash(self, &mut hasher, compilation, runtime);
    Ok(hasher.digest(&compilation.options.output.hash_digest))
  }

  fn name_for_condition(&self) -> Option<Box<str>> {
    // Align with https://github.com/webpack/webpack/blob/8241da7f1e75c5581ba535d127fa66aeb9eb2ac8/lib/NormalModule.js#L375
    let match_resource = self.match_resource();
    let resource = match_resource
      .as_deref()
      .unwrap_or_else(|| &self.resource_data)
      .resource();
    Some(
      rspack_util::identifier::split_at_query_mark(resource)
        .0
        .into(),
    )
  }

  fn lib_ident(&self, options: LibIdentOptions) -> Option<Cow<'_, str>> {
    let mut ident = String::new();
    if let Some(layer) = &self.layer {
      ident += "(";
      ident += layer;
      ident += ")/";
    }
    ident += &contextify(options.context, self.user_request());
    Some(Cow::Owned(ident))
  }

  fn get_resolve_options(&self, module_options: &ModuleOptions) -> Option<Arc<Resolve>> {
    module_options
      .get_rule_options(&self.effect_indices, self.module_type)
      .resolve
      .clone()
  }

  fn get_code_generation_dependencies(&self) -> Option<&[DependencyId]> {
    self
      .built_state
      .get()
      .and_then(|state| state.code_generation_dependencies.as_deref())
      .filter(|deps| !deps.is_empty())
  }

  fn get_presentational_dependencies(&self) -> Option<&[DependencyCodeGenerationRef]> {
    self
      .built_state
      .get()
      .and_then(|state| state.presentational_dependencies.as_deref())
      .filter(|deps| !deps.is_empty())
  }

  fn get_context(&self) -> Option<&Context> {
    Some(&self.context)
  }

  fn get_layer(&self) -> Option<&ModuleLayer> {
    self.layer.as_ref()
  }

  // Port from https://github.com/webpack/webpack/blob/main/lib/NormalModule.js#L1120
  fn get_side_effects_connection_state(
    &self,
    module_graph: &ModuleGraph,
    module_graph_cache: &ModuleGraphCacheArtifact,
    side_effects_state_artifact: &SideEffectsStateArtifact,
    module_chain: &mut IdentifierSet,
    connection_state_cache: &mut IdentifierMap<ConnectionState>,
  ) -> ConnectionState {
    module_graph_cache.cached_get_side_effects_connection_state(self.id(), || {
      if let Some(state) = connection_state_cache.get(&self.id) {
        return *state;
      }

      if let Some(side_effect_free) = module_declared_side_effect_free(self) {
        return ConnectionState::Active(!side_effect_free);
      }

      if module_analyzed_side_effect_free(self, side_effects_state_artifact) == Some(true) {
        // use module chain instead of is_evaluating_side_effects to mut module graph
        if module_chain.contains(&self.identifier()) {
          return ConnectionState::CircularConnection;
        }
        module_chain.insert(self.identifier());
        let mut current = ConnectionState::Active(false);
        for dependency in self.get_dependencies() {
          let state = dependency.get_module_evaluation_side_effects_state(
            module_graph,
            module_graph_cache,
            side_effects_state_artifact,
            module_chain,
            connection_state_cache,
          );
          if matches!(state, ConnectionState::Active(true)) {
            // TODO add optimization bailout
            module_chain.remove(&self.identifier());
            connection_state_cache.insert(self.id, ConnectionState::Active(true));
            return ConnectionState::Active(true);
          } else if !matches!(state, ConnectionState::CircularConnection) {
            current = current + state;
          }
        }
        module_chain.remove(&self.identifier());
        connection_state_cache.insert(self.id, current);
        return current;
      }
      ConnectionState::Active(true)
    })
  }

  fn get_concatenation_bailout_reason(
    &self,
    mg: &ModuleGraph,
    cg: &ChunkGraph,
  ) -> Option<Cow<'static, str>> {
    self
      .parser_and_generator
      .get_concatenation_bailout_reason(self, mg, cg)
  }

  fn factory_meta(&self) -> Option<Arc<FactoryMeta>> {
    self.factory_meta.get()
  }

  fn set_factory_meta(&self, factory_meta: FactoryMeta) {
    self.factory_meta.set(Some(Arc::new(factory_meta)));
  }

  fn reset_for_compilation(&self, factory_meta: Option<Arc<FactoryMeta>>) {
    self.factory_meta.set(factory_meta);
    *self
      .asset_filename_override
      .write()
      .expect("asset filename lock poisoned") = None;
  }

  fn build_info(&self) -> crate::FreezeReadGuard<'_, BuildInfo> {
    self.build_info.read()
  }

  fn freeze_build_info(&self) {
    self.build_info.freeze();
  }

  fn extend_build_assets(&self, assets: crate::CompilationAssets) {
    self.build_info.extend_assets(assets);
  }

  fn try_update_build_info(&self, f: &mut dyn FnMut(&mut BuildInfo)) -> bool {
    self.build_info.try_update(f).is_some()
  }

  fn build_meta(&self) -> crate::FreezeReadGuard<'_, BuildMeta> {
    self.build_meta.read()
  }

  fn freeze_build_meta(&self) -> &triomphe::Arc<BuildMeta> {
    self.build_meta.freeze()
  }
}

impl ModuleSourceMapConfig for NormalModule {
  fn get_source_map_kind(&self) -> SourceMapKind {
    self.source_map_kind.clone()
  }

  fn set_source_map_kind(&self, source_map_kind: SourceMapKind) {
    self.source_map_kind.set(&source_map_kind);
  }
}

impl Diagnosable for NormalModule {
  fn add_diagnostic(&mut self, _diagnostic: Diagnostic) {
    unreachable!("NormalModule diagnostics are set during build")
  }

  fn add_diagnostics(&mut self, _diagnostics: Vec<Diagnostic>) {
    unreachable!("NormalModule diagnostics are set during build")
  }

  fn diagnostics(&self) -> Cow<'_, [Diagnostic]> {
    Cow::Borrowed(
      self
        .built_state
        .get()
        .map_or(&[][..], |state| &state.diagnostics),
    )
  }
}

impl NormalModule {
  fn create_source(
    &self,
    context: &str,
    content: Content,
    source_map: Option<SourceMap>,
  ) -> Result<BoxSource> {
    if content.is_buffer() {
      return Ok(RawBufferSource::from(content.into_bytes()).boxed());
    }
    let source_map_kind = self.get_source_map_kind();
    if source_map_kind.enabled()
      && let Some(mut source_map) = source_map
    {
      contextify_source_map(context, &mut source_map);
      let content = content.into_string_lossy();
      return Ok(
        SourceMapSource::new(WithoutOriginalOptions {
          value: content,
          name: contextify_source_url(context, self.request()),
          source_map,
        })
        .boxed(),
      );
    }
    if source_map_kind.enabled()
      && let Content::String(content) = content
    {
      return Ok(
        OriginalSource::new(content, contextify_source_url(context, self.request())).boxed(),
      );
    }
    Ok(RawStringSource::from(content.into_string_lossy()).boxed())
  }
}
