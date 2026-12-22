use std::{borrow::Cow, sync::Arc};

use async_trait::async_trait;
use rspack_collections::Identifier;
use rspack_core::{
  AsyncDependenciesBlock, BoxDependency, BoxModule, BuildCachePolicy, BuildContext,
  CodeGenerationResultBuilder, Compilation, CompilerOptions, Context, DependenciesBlock,
  DependenciesBlockData, Etag, ExportsType, FactoryMetaStore, LibIdentOptions, Module,
  ModuleBuildResultState, ModuleCodeGenerationContext, ModuleGraph, ModuleIdentifier, ModuleLayer,
  ModuleType, NeedBuildContext, NormalModule, RuntimeGlobals, RuntimeSpec, SourceType,
  impl_module_state, module_update_hash,
  rspack_sources::{RawStringSource, SourceExt},
  runtime_mode::RuntimeMode,
};
use rspack_error::{Result, impl_empty_diagnosable_trait};
use rspack_hash::{RspackHash, RspackHashDigest, RspackHasher};
use rspack_util::json_stringify_str;

use super::{
  consume_shared_fallback_dependency::ConsumeSharedFallbackDependency,
  consume_shared_runtime_module::CodeGenerationDataConsumeShared,
};
use crate::{
  ConsumeVersion, EnhancedConsumeOptions, ShareScope, SharedIdentity, contextify_request,
  push_shared_identity_key, shared_identity_key,
  utils::{json_stringify, module_identifier_namespace},
};

#[derive(Debug)]
pub struct ConsumeSharedModule {
  build_result: ModuleBuildResultState,
  identifier: ModuleIdentifier,
  lib_ident: String,
  readable_identifier: String,
  context: Context,
  options: EnhancedConsumeOptions,
  // Preserve the original configuration key when a prefix share is expanded.
  configured_share_key: Option<String>,
  factory_meta: FactoryMetaStore,
}

impl ConsumeSharedModule {
  pub(crate) fn shared_identity(&self) -> SharedIdentity {
    SharedIdentity::new(
      &self.options.share_scope,
      &self.options.share_key,
      self.options.layer.as_deref(),
    )
  }

  pub fn share_scope(&self) -> &ShareScope {
    &self.options.share_scope
  }

  pub(crate) fn configured_share_key(&self) -> &str {
    self
      .configured_share_key
      .as_deref()
      .unwrap_or(&self.options.share_key)
  }

  pub(crate) fn set_configured_share_key(&mut self, key: String) {
    self.configured_share_key = Some(key);
  }

  pub(crate) fn required_version(&self) -> Option<&ConsumeVersion> {
    self.options.required_version.as_ref()
  }

  pub(crate) fn has_fallback(&self) -> bool {
    self.options.import.is_some()
  }

  pub(crate) fn is_singleton(&self) -> bool {
    self.options.singleton
  }

  pub fn new(context: Context, options: crate::ConsumeOptions, runtime_mode: RuntimeMode) -> Self {
    Self::new_enhanced(context, options.into(), runtime_mode)
  }

  fn format_readable_identifier(
    options: &EnhancedConsumeOptions,
    share_key: &str,
    import_resolved: Option<&str>,
  ) -> String {
    let scopes_key = options.share_scope.key();
    format!(
      "consume shared module ({}){} {}@{}{}{}{}{}",
      scopes_key,
      options
        .layer
        .as_ref()
        .map_or_default(|layer| format!(" ({layer})")),
      share_key,
      options
        .required_version
        .as_ref()
        .map_or_else(|| "*".to_string(), |v| v.to_string()),
      if options.strict_version {
        " (strict)"
      } else {
        ""
      },
      if options.singleton {
        " (singleton)"
      } else {
        ""
      },
      import_resolved.map_or_default(|f| format!(" (fallback: {f})")),
      if options.eager { " (eager)" } else { "" },
    )
  }

  fn format_identifier(
    readable_identifier: &str,
    share_scope: &ShareScope,
    share_key: &str,
    layer: Option<&str>,
  ) -> String {
    // Same layout convention as webpack's shared modules: `(scope)`, then
    // ` (layer)` when layered, then `shareKey@requiredVersion` and flags.
    // External manifest readers parse it by token position.
    let mut identifier = String::with_capacity(readable_identifier.len() + 32);
    identifier.push_str(readable_identifier);
    identifier.push_str(" [identity:");
    push_shared_identity_key(&mut identifier, share_scope, share_key, layer);
    identifier.push(']');
    identifier
  }

  fn format_lib_ident(
    namespace: &str,
    share_scope: &ShareScope,
    layer: Option<&str>,
    share_key: &str,
    import: Option<&str>,
  ) -> String {
    if layer.is_none() && matches!(share_scope, ShareScope::Single(_)) {
      format!(
        "{namespace}/sharing/consume/{}/{share_key}{}",
        share_scope.key(),
        import.map_or_default(|r| format!("/{r}"))
      )
    } else {
      let identity_key = shared_identity_key(share_scope, share_key, layer);
      format!(
        "{namespace}/sharing/consume/{identity_key}{}",
        import.map_or_default(|r| format!("/{r}"))
      )
    }
  }

  pub fn new_enhanced(
    context: Context,
    mut options: EnhancedConsumeOptions,
    runtime_mode: RuntimeMode,
  ) -> Self {
    // A package self-reference and a wildcard dependency share one consumer
    // and both emit "*". Keep its runtime hash independent of resolution order.
    if let Some(ConsumeVersion::Version(version)) = &options.required_version
      && version == "*"
    {
      options.required_version = None;
    }
    let namespace = module_identifier_namespace(runtime_mode);
    let readable_identifier = Self::format_readable_identifier(
      &options,
      &options.share_key,
      options.import_resolved.as_deref(),
    );
    let identifier = Self::format_identifier(
      &readable_identifier,
      &options.share_scope,
      &options.share_key,
      options.layer.as_deref(),
    );
    let lib_ident = Self::format_lib_ident(
      namespace,
      &options.share_scope,
      options.layer.as_deref(),
      &options.share_key,
      options.import.as_deref(),
    );
    Self {
      build_result: ModuleBuildResultState::default(),
      identifier: ModuleIdentifier::from(identifier.as_ref()),
      lib_ident,
      readable_identifier,
      context,
      options,
      configured_share_key: None,
      factory_meta: Default::default(),
    }
  }
}

#[async_trait]
impl Module for ConsumeSharedModule {
  impl_module_state!();

  fn identifier(&self) -> Identifier {
    self.identifier
  }

  fn size(&self, _source_type: Option<&SourceType>) -> f64 {
    42.0
  }

  fn module_type(&self) -> &ModuleType {
    &ModuleType::ConsumeShared
  }

  fn source_types(&self, _module_graph: &ModuleGraph) -> &[SourceType] {
    &[SourceType::ConsumeShared]
  }

  fn readable_identifier(&self, context: &Context) -> Cow<'_, str> {
    let context = context.as_str();
    if context.is_empty() {
      return self.readable_identifier.as_str().into();
    }
    let share_key = contextify_request(context, &self.options.share_key);
    let fallback = self
      .options
      .import_resolved
      .as_deref()
      .map(|f| contextify_request(context, f));
    if matches!(share_key, Cow::Borrowed(_)) && !matches!(fallback, Some(Cow::Owned(_))) {
      return self.readable_identifier.as_str().into();
    }
    Self::format_readable_identifier(&self.options, &share_key, fallback.as_deref()).into()
  }

  fn relative_identifier(&self, context: &str) -> Cow<'_, str> {
    if context.is_empty() {
      return Cow::Borrowed(self.identifier.as_str());
    }
    let share_key = contextify_request(context, &self.options.share_key);
    let fallback = self
      .options
      .import_resolved
      .as_deref()
      .map(|f| contextify_request(context, f));
    if matches!(share_key, Cow::Borrowed(_)) && !matches!(fallback, Some(Cow::Owned(_))) {
      return Cow::Borrowed(self.identifier.as_str());
    }
    let readable = Self::format_readable_identifier(&self.options, &share_key, fallback.as_deref());
    Cow::Owned(Self::format_identifier(
      &readable,
      &self.options.share_scope,
      &share_key,
      self.options.layer.as_deref(),
    ))
  }

  fn push_relative_identifier(&self, context: &str, out: &mut String) {
    out.push_str(&self.relative_identifier(context));
  }

  fn lib_ident(&self, options: LibIdentOptions) -> Option<Cow<'_, str>> {
    if options.context.is_empty() {
      return Some(self.lib_ident.as_str().into());
    }
    let share_key = contextify_request(options.context, &self.options.share_key);
    let import = self
      .options
      .import
      .as_deref()
      .map(|import| contextify_request(options.context, import));
    if matches!(share_key, Cow::Borrowed(_)) {
      if let Some(raw_import) = self.options.import.as_deref()
        && let Some(Cow::Owned(relative_import)) = import
        && let Some(prefix) = self.lib_ident.strip_suffix(raw_import)
      {
        let mut ident = String::with_capacity(prefix.len() + relative_import.len());
        ident.push_str(prefix);
        ident.push_str(&relative_import);
        return Some(ident.into());
      }
      return Some(self.lib_ident.as_str().into());
    }
    let namespace = self
      .lib_ident
      .split_once('/')
      .map_or("webpack", |(ns, _)| ns);
    Some(
      Self::format_lib_ident(
        namespace,
        &self.options.share_scope,
        self.options.layer.as_deref(),
        &share_key,
        import.as_deref(),
      )
      .into(),
    )
  }

  fn get_layer(&self) -> Option<&ModuleLayer> {
    self.options.layer.as_ref()
  }

  fn get_context(&self) -> Option<&Context> {
    Some(&self.context)
  }

  fn get_exports_type(
    &self,
    module_graph: &ModuleGraph,
    module_graph_cache: &rspack_core::ModuleGraphCacheArtifact,
    exports_info_artifact: &rspack_core::ExportsInfoArtifact,
    strict: bool,
  ) -> ExportsType {
    if self.options.import.is_none() {
      return ExportsType::Dynamic;
    }

    let fallback_dependency = if self.options.eager {
      self.get_dependency_ids().next()
    } else {
      self
        .get_blocks()
        .first()
        .and_then(|block_id| module_graph.block_by_id(block_id))
        .and_then(|block| block.get_dependency_ids().next())
    };
    let Some(fallback_module) =
      fallback_dependency.and_then(|dep_id| module_graph.get_module_by_dependency_id(dep_id))
    else {
      return ExportsType::Dynamic;
    };

    fallback_module.get_exports_type(
      module_graph,
      module_graph_cache,
      exports_info_artifact,
      strict,
    )
  }

  fn build_cache_policy(&self, _options: &CompilerOptions) -> BuildCachePolicy {
    BuildCachePolicy::Enabled(self.options.import.as_deref().map(Etag::from))
  }

  async fn need_build(&self, context: &NeedBuildContext<'_>) -> Result<bool> {
    Ok(context.force_build)
  }

  async fn build(
    mut self: Box<Self>,
    _build_context: Arc<BuildContext>,
    _: Option<&Compilation>,
  ) -> Result<BoxModule> {
    let mut blocks = vec![];
    let mut dependencies = vec![];
    if let Some(fallback) = &self.options.import {
      let dep = BoxDependency::new(ConsumeSharedFallbackDependency::new(
        fallback.to_owned(),
        self.options.layer.clone(),
      ));
      if self.options.eager {
        dependencies.push(dep);
      } else {
        let block = AsyncDependenciesBlock::new(self.identifier, None, None, vec![dep], None);
        blocks.push(Box::new(block));
      }
    }

    self.build_result.get_mut().dependencies_block =
      DependenciesBlockData::new(dependencies, blocks);
    Ok(BoxModule::new(self))
  }

  // #[tracing::instrument("ConsumeSharedModule::code_generation", skip_all, fields(identifier = ?self.identifier()))]
  async fn code_generation(
    &self,
    code_generation_context: &mut ModuleCodeGenerationContext,
  ) -> Result<CodeGenerationResultBuilder> {
    let ModuleCodeGenerationContext {
      compilation,
      runtime_template,
      ..
    } = code_generation_context;

    let mut code_generation_result = CodeGenerationResultBuilder::default();
    runtime_template
      .runtime_requirements_mut()
      .insert(RuntimeGlobals::SHARE_SCOPE_MAP);

    let mut function = String::from("loaders.load");
    let mut args = vec![
      json_stringify(&self.options.share_scope),
      json_stringify_str(&self.options.share_key),
    ];
    if let Some(version) = &self.options.required_version {
      if self.options.strict_version {
        function += "Strict";
      }
      if self.options.singleton {
        function += "Singleton";
      }
      let version = json_stringify_str(&version.to_string());
      args.push(format!("loaders.parseRange({version})"));
      function += "VersionCheck";
    } else if self.options.singleton {
      function += "Singleton";
    }
    let factory = self.options.import.as_ref().map(|fallback| {
      if self.options.eager {
        runtime_template.sync_module_factory(
          self
            .get_dependency_ids()
            .next()
            .expect("should have fallback dependency"),
          fallback,
          compilation,
        )
      } else {
        runtime_template.async_module_factory(&self.get_blocks()[0], fallback, compilation)
      }
    });
    code_generation_result.add(
      SourceType::ConsumeShared,
      RawStringSource::from(factory.clone().unwrap_or_else(|| "undefined".to_string())).boxed(),
    );
    let module_graph = compilation.get_module_graph();
    let fallback_dependency = self.get_dependency_ids().next().or_else(|| {
      self
        .get_blocks()
        .first()
        .and_then(|block| module_graph.block_by_id(block))
        .and_then(|block| block.get_dependency_ids().next())
    });
    let context = compilation.options.context.as_str();
    let resource = fallback_dependency
      .and_then(|dependency| module_graph.get_module_by_dependency_id(dependency))
      .and_then(|module| {
        module.name_for_condition().map(|name| {
          let resource = module.as_any().downcast_ref::<NormalModule>().map_or_else(
            || name.into(),
            |module| module.resource_resolved_data().resource().to_string(),
          );
          contextify_request(context, &resource).into_owned()
        })
      });
    let import = self
      .options
      .import
      .as_deref()
      .map(|import| contextify_request(context, import).into_owned());
    code_generation_result
      .data_mut()
      .insert(CodeGenerationDataConsumeShared {
        share_scope: self.options.share_scope.clone(),
        share_key: self.options.share_key.clone(),
        import,
        resource,
        required_version: self.options.required_version.clone(),
        strict_version: self.options.strict_version,
        singleton: self.options.singleton,
        eager: self.options.eager,
        layer: self.options.layer.clone(),
        fallback: factory,
        tree_shaking_mode: self.options.tree_shaking_mode.clone(),
      });
    Ok(code_generation_result)
  }

  async fn get_runtime_hash(
    &self,
    compilation: &Compilation,
    runtime: Option<&RuntimeSpec>,
  ) -> Result<RspackHashDigest> {
    let mut hasher = RspackHasher::from(&compilation.options.output);
    let context = compilation.options.context.as_str();
    let EnhancedConsumeOptions {
      request,
      issuer_layer,
      layer,
      import,
      import_resolved,
      share_key,
      share_scope,
      required_version,
      package_name,
      strict_version,
      singleton,
      eager,
      tree_shaking_mode,
    } = &self.options;
    request
      .as_deref()
      .map(|r| contextify_request(context, r))
      .hash(&mut hasher);
    issuer_layer.hash(&mut hasher);
    layer.hash(&mut hasher);
    import
      .as_deref()
      .map(|i| contextify_request(context, i))
      .hash(&mut hasher);
    import_resolved
      .as_deref()
      .map(|f| contextify_request(context, f))
      .hash(&mut hasher);
    contextify_request(context, share_key).hash(&mut hasher);
    share_scope.hash(&mut hasher);
    required_version.hash(&mut hasher);
    package_name.hash(&mut hasher);
    strict_version.hash(&mut hasher);
    singleton.hash(&mut hasher);
    eager.hash(&mut hasher);
    tree_shaking_mode.hash(&mut hasher);
    module_update_hash(self, &mut hasher, compilation, runtime);
    Ok(hasher.digest(&compilation.options.output.hash_digest))
  }
}

impl_empty_diagnosable_trait!(ConsumeSharedModule);
