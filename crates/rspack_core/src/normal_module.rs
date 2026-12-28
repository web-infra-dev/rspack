use std::{borrow::Cow, sync::Arc};

use derive_more::Debug;
use rspack_collections::{IdentifierMap, SsoHashSet};
use rspack_error::{Diagnosable, Diagnostic, Result, error};
use rspack_fs::ReadableFileSystem;
use rspack_hash::{RspackHash, RspackHashDigest, RspackHasher};
use rspack_hook::define_hook;
use rspack_loader_runner::{
  Content, LoaderContext, LoaderMetadataList, ResourceData, create_loader_items, run_loaders,
};
use rspack_sources::{
  BoxSource, CachedSource, OriginalSource, RawBufferSource, RawStringSource, SourceExt, SourceMap,
  SourceMapSource, WithoutOriginalOptions,
};
use serde_json::json;
use tracing::{Instrument, info_span};

use crate::{
  BoxLoader, BoxModule, BuildContext, ChunkGraph, CodeGenerationResultBuilder, Compilation,
  ConcatenationBailout, ConnectionState, Context, DependenciesBlock, DependenciesBlockData,
  FactoryMetaStore, GenerateContext, GeneratorOptions, LibIdentOptions, Module,
  ModuleBuildResultState, ModuleCodeGenerationContext, ModuleGraph, ModuleGraphCacheArtifact,
  ModuleIdentifier, ModuleLayer, ModuleOptions, ModuleRuleEffectIndices, ModuleType,
  NeedBuildContext, NormalModuleCreateData, OptimizationBailoutItem, OutputOptions, ParseContext,
  ParseResult, ParserAndGenerator, ParserOptions, Resolve, RspackLoaderRunnerPlugin, RunnerContext,
  RuntimeGlobals, RuntimeSpec, SideEffectsStateArtifact, SnapshotValidationResult, SourceType,
  ValueCacheVersions, cache::FileSystemInfo, contextify, contextify_source_map,
  contextify_source_url, diagnostics::ModuleBuildError, get_context, impl_module_state,
  module_analyzed_side_effect_free, module_declared_side_effect_free, module_update_hash,
  utils::SourceSizeCache,
};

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
define_hook!(NormalModuleLoader: Sync(loader_context: &mut LoaderContext<RunnerContext>),tracing=false);
define_hook!(NormalModuleLoaderStartYielding: Series(loader_context: &mut LoaderContext<RunnerContext>),tracing=false);
define_hook!(NormalModuleBeforeLoaders: Series(module: &mut NormalModule),tracing=false);

#[derive(Debug, Default)]
pub struct NormalModuleHooks {
  pub read_resource: NormalModuleReadResourceHook,
  pub loader: NormalModuleLoaderHook,
  pub loader_yield: NormalModuleLoaderStartYieldingHook,
  pub before_loaders: NormalModuleBeforeLoadersHook,
}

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
  /// Updated during module graph repair when multiple factorizations resolve to this module.
  user_request: std::sync::RwLock<Option<Box<str>>>,
  /// Request without resolving
  raw_request: Box<str>,
  /// The resolved module type of a module
  module_type: ModuleType,
  /// Layer of the module
  layer: Option<ModuleLayer>,
  /// Affiliated parser and generator to the module type
  parser_and_generator: Box<dyn ParserAndGenerator>,
  /// Resource matched with inline match resource, (`!=!` syntax)
  match_resource: Option<Box<ResourceData>>,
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

  cached_source_sizes: SourceSizeCache,

  factory_meta: FactoryMetaStore,
  build_result: ModuleBuildResultState,
  /// A seal-stage override, excluded from reusable build state.
  asset_filename_override: std::sync::RwLock<Option<crate::Filename>>,
}

impl NormalModule {
  pub fn create_identifier(data: &NormalModuleCreateData, modifiers: &[&str]) -> ModuleIdentifier {
    let module_type =
      (!data.module_type.is_js_auto() || data.layer.is_some()).then_some(data.module_type.as_str());
    if module_type.is_none() && modifiers.is_empty() {
      return data.request.as_str().into();
    }

    let layer = data.layer.as_deref();
    let modifiers_len = if modifiers.is_empty() {
      0
    } else {
      modifiers.iter().map(|part| part.len()).sum::<usize>() + modifiers.len() + 1
    };
    let mut id = String::with_capacity(
      module_type.map_or(0, |ty| ty.len() + 1)
        + data.request.len()
        + layer.map_or(0, |layer| layer.len() + 2)
        + modifiers_len,
    );
    if let Some(ty) = module_type {
      id.push_str(ty);
      id.push('|');
    }
    id.push_str(&data.request);
    if let Some(layer) = layer {
      id.push('[');
      id.push_str(layer);
      id.push(']');
    }
    if let Some((first, rest)) = modifiers.split_first() {
      id.push('(');
      id.push_str(first);
      for part in rest {
        id.push('|');
        id.push_str(part);
      }
      id.push(')');
    }
    id.into()
  }

  pub fn new(id: ModuleIdentifier, data: NormalModuleCreateData) -> Self {
    let resource_data = data.resource_resolve_data;
    let mut build_result = ModuleBuildResultState::default();
    build_result.get_mut().build_info_mut().import_phase = data.import_phase;
    Self {
      id,
      context: data.context.unwrap_or_else(|| get_context(&resource_data)),
      request: (data.request != id.as_str()).then(|| data.request.into_boxed_str()),
      user_request: std::sync::RwLock::new(
        (data.user_request != resource_data.resource()).then(|| data.user_request.into_boxed_str()),
      ),
      raw_request: data.raw_request.into_boxed_str(),
      module_type: data.module_type,
      layer: data.layer,
      parser_and_generator: data.parser_and_generator,
      effect_indices: data.effect_indices,
      match_resource: data.match_resource,
      resource_data,
      loaders: data.loaders,
      loader_metadata: data.loader_metadata,
      extract_source_map: data.extract_source_map,
      cached_source_sizes: SourceSizeCache::default(),
      factory_meta: Default::default(),
      build_result,
      asset_filename_override: Default::default(),
    }
  }

  pub fn id(&self) -> ModuleIdentifier {
    self.id
  }

  pub(crate) fn name_for_condition_str(&self) -> &str {
    // Align with https://github.com/webpack/webpack/blob/8241da7f1e75c5581ba535d127fa66aeb9eb2ac8/lib/NormalModule.js#L375
    let resource = self
      .match_resource()
      .unwrap_or_else(|| &self.resource_data)
      .resource();
    rspack_util::identifier::split_at_query_mark(resource).0
  }

  pub fn match_resource(&self) -> Option<&ResourceData> {
    self.match_resource.as_deref()
  }

  pub fn match_resource_mut(&mut self) -> &mut Option<Box<ResourceData>> {
    &mut self.match_resource
  }

  pub fn resource_resolved_data(&self) -> &Arc<ResourceData> {
    &self.resource_data
  }

  pub fn request(&self) -> &str {
    self.request.as_deref().unwrap_or_else(|| self.id.as_str())
  }

  pub fn user_request(&self) -> Cow<'_, str> {
    let guard = self
      .user_request
      .read()
      .expect("user request lock poisoned");
    match guard.as_deref() {
      Some(user_request) => Cow::Owned(user_request.to_owned()),
      None => Cow::Borrowed(self.resource_data.resource()),
    }
  }

  pub(crate) fn user_request_override(&self) -> Option<Box<str>> {
    self
      .user_request
      .read()
      .expect("user request lock poisoned")
      .clone()
  }

  pub(crate) fn has_user_request_override(&self) -> bool {
    self
      .user_request
      .read()
      .expect("user request lock poisoned")
      .is_some()
  }

  pub(crate) fn set_user_request_override(&self, user_request: Option<Box<str>>) -> bool {
    let mut guard = self
      .user_request
      .write()
      .expect("user request lock poisoned");
    if *guard == user_request {
      return false;
    }
    *guard = user_request;
    true
  }

  pub(crate) fn update_user_request_override_if_smaller(
    &self,
    candidate: Option<&str>,
    compare: impl Fn(Option<&str>, Option<&str>) -> std::cmp::Ordering,
  ) -> bool {
    {
      let guard = self
        .user_request
        .read()
        .expect("user request lock poisoned");
      if !compare(candidate, guard.as_deref()).is_lt() {
        return false;
      }
    }
    let mut guard = self
      .user_request
      .write()
      .expect("user request lock poisoned");
    if !compare(candidate, guard.as_deref()).is_lt() {
      return false;
    }
    *guard = candidate.map(Box::from);
    true
  }

  pub fn raw_request(&self) -> &str {
    &self.raw_request
  }

  pub fn loaders(&self) -> &[BoxLoader] {
    &self.loaders
  }

  pub fn has_parallel_js_loaders(&self) -> bool {
    let metadata = self.loader_metadata.as_deref();
    self.loaders.iter().enumerate().any(|(index, loader)| {
      let metadata = metadata
        .and_then(|list| list.get(index))
        .and_then(Option::as_deref);
      loader
        .execution_kind()
        .resolve(metadata)
        .is_parallel_javascript()
    })
  }

  pub fn error(&self) -> Option<&Diagnostic> {
    self.build_result.get().error()
  }

  pub fn parser_and_generator(&self) -> &dyn ParserAndGenerator {
    &*self.parser_and_generator
  }

  #[tracing::instrument(
    "NormalModule:build_hash", skip_all,fields(
      resource = self.resource_data.resource()
    )
  )]
  fn init_build_hash(&self, output_options: &OutputOptions) -> RspackHashDigest {
    let build_result = self.build_result.get();
    let mut hasher = RspackHasher::from(output_options);
    "source".hash(&mut hasher);
    if let Some(error) = build_result.error() {
      error.message.hash(&mut hasher);
    } else if let Some(s) = &build_result.source {
      std::hash::Hash::hash(s, &mut hasher);
    }
    "meta".hash(&mut hasher);
    build_result.build_meta.hash(&mut hasher);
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
}

#[async_trait::async_trait]
impl Module for NormalModule {
  impl_module_state!();

  #[inline]
  fn identifier(&self) -> ModuleIdentifier {
    self.id
  }

  fn module_type(&self) -> &ModuleType {
    &self.module_type
  }

  fn source_types(&self, module_graph: &ModuleGraph) -> &[SourceType] {
    self.parser_and_generator.source_types(self, module_graph)
  }

  fn readable_identifier(&self, context: &Context) -> Cow<'_, str> {
    Cow::Owned(context.shorten(&self.user_request()))
  }

  fn size(&self, source_type: Option<&SourceType>) -> f64 {
    if let Some(source_type) = source_type
      && self.build_result.built().is_some()
    {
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
    let Some(build_result) = self.build_result.built() else {
      return true;
    };
    let build_info = build_result.build_info();
    !build_info.cacheable
      || value_cache_version.has_diff(&build_info.value_dependencies)
      || build_result.error.is_some()
  }

  async fn need_build(&self, context: &NeedBuildContext<'_>) -> Result<bool> {
    let build_result = context.build_result;
    if context.force_build || build_result.error.is_some() {
      return Ok(true);
    }

    let build_info = build_result.build_info();
    if !build_info.cacheable {
      return Ok(true);
    }

    let Some(snapshot) = build_info.snapshot.get() else {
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

  async fn prepare_build_cache(
    &self,
    file_system_info: &FileSystemInfo,
    build_start_time: u64,
  ) -> Result<()> {
    let build_result = self.build_result.get();
    let build_info = build_result.build_info();
    if !build_info.cacheable || build_result.error.is_some() {
      return Ok(());
    }
    let snapshot = file_system_info
      .create_snapshot(
        Some(build_start_time),
        &build_info.dependencies.file,
        build_info.dependencies.context(),
        build_info.dependencies.missing(),
        file_system_info.module_strategy(),
      )
      .await?;
    let _ = build_info.snapshot.set(snapshot);
    Ok(())
  }

  #[tracing::instrument("NormalModule:build", skip_all, fields(
    perfetto.track_name = "Module Build",
    perfetto.process_name = "Rspack Build Detail",
    module.resource = self.resource_resolved_data().resource(),
    module.identifier = self.identifier().as_str(),
    module.loaders = ?self.loaders.iter().map(|l| l.request()).collect::<Vec<_>>())
  )]
  async fn build(
    mut self: Box<Self>,
    build_context: Arc<BuildContext>,
    _compilation: Option<&Compilation>,
  ) -> Result<BoxModule> {
    self.cached_source_sizes = SourceSizeCache::default();
    {
      let build_result = self.build_result.get_mut();
      build_result.dependencies_block = Default::default();
      build_result.error = None;
      build_result.diagnostics.clear();
      build_result.code_generation_dependencies.clear();
      build_result.presentational_dependencies.clear();
      // so does webpack
      build_result.parsed = true;
      let build_info = build_result.build_info_mut();
      build_info.snapshot = Default::default();
      build_info.optimization_bailouts.clear();
    }

    let no_parse = if let Some(no_parse) = build_context.compiler_options.module.no_parse.as_ref() {
      no_parse.try_match(self.request()).await?
    } else {
      false
    };

    build_context
      .plugin_driver
      .normal_module_hooks
      .before_loaders
      .call(self.as_mut())
      .await?;

    let plugin = Arc::new(RspackLoaderRunnerPlugin {
      build_context: build_context.clone(),
      extract_source_map: self.extract_source_map,
    });

    let fs = build_context.fs.clone();
    let (loader_result, err) = run_loaders(
      create_loader_items(&self.loaders, self.loader_metadata.as_ref()),
      self.resource_data.clone(),
      Some(plugin),
      RunnerContext {
        build_context,
        source_map_kind: self.build_result.get().source_map_kind,
        module: self,
      },
      fs,
    )
    .instrument(info_span!("NormalModule:run_loaders",))
    .await;
    let RunnerContext {
      build_context,
      module,
      ..
    } = loader_result.context;
    self = module;

    let build_result = self.build_result.get_mut();
    build_result.diagnostics.extend(loader_result.diagnostics);

    let build_info = build_result.build_info_mut();
    build_info.cacheable = loader_result.cacheable;
    build_info.dependencies = loader_result.dependencies.into();

    if let Some(err) = err {
      build_result.source = None;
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
      let error_index = build_result.diagnostics.len();
      build_result.diagnostics.push(diagnostic);
      build_result.mark_as_errored(error_index);
      let hash = self.init_build_hash(&build_context.compiler_options.output);
      self.build_result.get_mut().build_info_mut().hash = Some(hash);
      return Ok(BoxModule::new(self));
    }

    let rule_options = build_context
      .compiler_options
      .module
      .get_rule_options(&self.effect_indices, self.module_type);
    let is_binary = rule_options
      .generator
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

    if no_parse {
      let build_result = self.build_result.get_mut();
      build_result.parsed = false;
      build_result.source = Some(source);
      build_result.code_generation_dependencies.clear();
      build_result.presentational_dependencies.clear();
      let hash = self.init_build_hash(&build_context.compiler_options.output);
      self.build_result.get_mut().build_info_mut().hash = Some(hash);
      return Ok(BoxModule::new(self));
    }

    let factory_meta = self.factory_meta.get();
    let build_result = self.build_result.get_mut();
    let (
      ParseResult {
        source,
        dependencies,
        blocks,
        mut presentational_dependencies,
        code_generation_dependencies,
        side_effects_bailout,
      },
      diagnostics,
    ) = self
      .parser_and_generator
      .parse(ParseContext {
        source: source.clone(),
        module_identifier: self.id,
        module_parser_options: rule_options.parser.as_deref(),
        module_generator_options: rule_options.generator.as_deref(),
        module_type: &self.module_type,
        module_layer: self.layer.as_ref(),
        module_match_resource: self.match_resource.as_deref(),
        module_source_map_kind: build_result.source_map_kind,
        loaders: &self.loaders,
        resource_data: &self.resource_data,
        compiler_options: &build_context.compiler_options,
        value_cache_versions: &build_context.value_cache_versions,
        additional_data: loader_result.additional_data,
        factory_meta: factory_meta.as_ref(),
        build_info: &mut build_result.build_info,
        build_meta: &mut build_result.build_meta,
        parse_meta: loader_result.parse_meta,
        runtime_template: &build_context.runtime_template,
      })
      .await?
      .split_into_parts();

    build_result.source = Some(source);
    let diagnostics_start = build_result.diagnostics.len();
    build_result.diagnostics.extend(diagnostics);
    if let Some(offset) = build_result.diagnostics[diagnostics_start..]
      .iter()
      .position(|diagnostic| diagnostic.is_error())
    {
      build_result.mark_as_errored(diagnostics_start + offset);
      let hash = self.init_build_hash(&build_context.compiler_options.output);
      self.build_result.get_mut().build_info_mut().hash = Some(hash);
      return Ok(BoxModule::new(self));
    }

    if let Some(side_effects_bailout) = side_effects_bailout {
      let bailouts = &mut self
        .build_result
        .get_mut()
        .build_info_mut()
        .optimization_bailouts;
      // The parser produces at most one side effects bailout per module.
      bailouts.reserve_exact(1);
      bailouts.push(OptimizationBailoutItem::SideEffects {
        node_type: side_effects_bailout.ty,
        loc: side_effects_bailout.loc,
        module: self.id,
      });
    }
    // Only side effects used in code_generate can stay here
    // Other side effects should be set outside use_cache
    let build_result = self.build_result.get_mut();
    build_result.code_generation_dependencies = code_generation_dependencies;
    presentational_dependencies.shrink_to_fit();
    build_result.presentational_dependencies = presentational_dependencies;
    build_result.dependencies_block = DependenciesBlockData::new(dependencies, blocks);
    let hash = self.init_build_hash(&build_context.compiler_options.output);
    self.build_result.get_mut().build_info_mut().hash = Some(hash);

    Ok(BoxModule::new(self))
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
    let build_result = self.build_result.get();
    let Some(source) = &build_result.source else {
      return Err(error!(
        "Failed to generate code because ast or source is not set for module {}",
        self.request()
      ));
    };

    let mut code_generation_result = CodeGenerationResultBuilder::default();
    if !build_result.parsed {
      runtime_template
        .runtime_requirements_mut()
        .insert(RuntimeGlobals::MODULE | RuntimeGlobals::EXPORTS | RuntimeGlobals::THIS_AS_EXPORTS);
    }

    let module_graph = compilation.get_module_graph();
    let rule_options = compilation
      .options
      .module
      .get_rule_options(&self.effect_indices, self.module_type);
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
            module_parser_options: rule_options.parser.as_deref(),
            module_generator_options: rule_options.generator.as_deref(),
            runtime: *runtime,
            concatenation_scope: concatenation_scope.as_mut(),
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
    self.build_info().hash.hash(&mut hasher);
    // For built failed NormalModule, hash will be calculated by build_info.hash, which contains error message
    if self.build_result.get().source.is_some() && self.parser_and_generator.has_runtime_hash() {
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
    Some(self.name_for_condition_str().into())
  }

  fn lib_ident(&self, options: LibIdentOptions) -> Option<Cow<'_, str>> {
    let request = contextify(options.context, &self.user_request());
    let ident = match &self.layer {
      Some(layer) => ["(", layer, ")/", &request].concat(),
      None => request,
    };
    Some(Cow::Owned(ident))
  }

  fn get_resolve_options(&self, module_options: &ModuleOptions) -> Option<Arc<Resolve>> {
    module_options
      .get_rule_options(&self.effect_indices, self.module_type)
      .resolve
      .clone()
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
    module_chain: &mut SsoHashSet<ModuleIdentifier>,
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
        if !module_chain.insert(self.id) {
          return ConnectionState::CircularConnection;
        }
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
            current = state;
            break;
          }
          if !matches!(state, ConnectionState::CircularConnection) {
            current = current + state;
          }
        }
        // Each pending module will cache its result as this path unwinds.
        if connection_state_cache.is_empty() {
          connection_state_cache.reserve(module_chain.len());
        }
        module_chain.remove(&self.id);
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
  ) -> Option<ConcatenationBailout> {
    self
      .parser_and_generator
      .get_concatenation_bailout_reason(self, mg, cg)
  }
}

impl Diagnosable for NormalModule {
  fn add_diagnostic(&mut self, diagnostic: Diagnostic) {
    self.build_result.get_mut().diagnostics.push(diagnostic);
  }

  fn add_diagnostics(&mut self, mut diagnostics: Vec<Diagnostic>) {
    self
      .build_result
      .get_mut()
      .diagnostics
      .append(&mut diagnostics);
  }

  fn diagnostics(&self) -> Cow<'_, [Diagnostic]> {
    Cow::Borrowed(&self.build_result.get().diagnostics)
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
    let source_map_kind = self.build_result.get().source_map_kind;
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
