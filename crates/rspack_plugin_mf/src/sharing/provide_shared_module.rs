use std::{borrow::Cow, sync::Arc};

use async_trait::async_trait;
use rspack_collections::Identifier;
use rspack_core::{
  AsyncDependenciesBlock, BoxDependency, BoxModule, BuildCachePolicy, BuildContext,
  CodeGenerationResultBuilder, Compilation, CompilerOptions, Context, DependenciesBlock,
  DependenciesBlockData, Etag, FactoryMetaStore, LibIdentOptions, Module, ModuleBuildResultState,
  ModuleCodeGenerationContext, ModuleGraph, ModuleIdentifier, ModuleLayer, ModuleType,
  NeedBuildContext, RuntimeGlobals, RuntimeSpec, SourceType, impl_module_state, module_update_hash,
  runtime_mode::RuntimeMode,
};
use rspack_error::{Result, impl_empty_diagnosable_trait};
use rspack_hash::{RspackHashDigest, RspackHasher};

use super::{
  provide_for_shared_dependency::ProvideForSharedDependency,
  provide_shared_dependency::push_provider_behavior,
  provide_shared_plugin::ProvideVersion,
  share_runtime_module::{
    CodeGenerationDataShareInit, DataInitInfo, ProvideSharedInfo, ShareInitData,
  },
};
use crate::{
  ConsumeVersion, ShareScope, SharedIdentity, contextify_request, push_shared_identity_key,
  shared_identity_key, utils::module_identifier_namespace,
};

#[derive(Debug)]
pub struct ProvideSharedModule {
  identifier: ModuleIdentifier,
  lib_ident: String,
  readable_identifier: String,
  name: String,
  share_scope: ShareScope,
  version: ProvideVersion,
  request: String,
  eager: bool,
  singleton: Option<bool>,
  required_version: Option<ConsumeVersion>,
  strict_version: Option<bool>,
  layer: Option<String>,
  tree_shaking_mode: Option<String>,
  factory_meta: FactoryMetaStore,
  build_result: ModuleBuildResultState,
}

impl ProvideSharedModule {
  #[allow(clippy::too_many_arguments)]
  pub fn new(
    share_scope: ShareScope,
    name: String,
    version: ProvideVersion,
    request: String,
    eager: bool,
    singleton: Option<bool>,
    required_version: Option<ConsumeVersion>,
    strict_version: Option<bool>,
    tree_shaking_mode: Option<String>,
    runtime_mode: RuntimeMode,
  ) -> Self {
    Self::new_enhanced(
      share_scope,
      name,
      version,
      request,
      eager,
      singleton,
      required_version,
      strict_version,
      None,
      tree_shaking_mode,
      runtime_mode,
    )
  }

  fn format_readable_identifier(
    share_scope: &ShareScope,
    layer: Option<&str>,
    name: &str,
    version: &ProvideVersion,
    request: &str,
  ) -> String {
    format!(
      "provide shared module ({}){} {name}@{version} = {request}",
      share_scope.key(),
      layer.map_or_default(|layer| format!(" ({layer})")),
    )
  }

  #[allow(clippy::too_many_arguments)]
  fn format_identifier(
    readable_identifier: &str,
    share_scope: &ShareScope,
    layer: Option<&str>,
    name: &str,
    eager: bool,
    singleton: Option<bool>,
    required_version: Option<&ConsumeVersion>,
    strict_version: Option<bool>,
    tree_shaking_mode: Option<&str>,
  ) -> String {
    // Same layout as webpack's ProvideSharedModule: `(scope)`, then ` (layer)`
    // when layered, then `name@version = request`. External manifest readers
    // parse it by token position.
    let mut identifier = String::with_capacity(readable_identifier.len() + 64);
    identifier.push_str(readable_identifier);
    identifier.push_str(" [identity:");
    push_shared_identity_key(&mut identifier, share_scope, name, layer);
    identifier.push_str("] [behavior:");
    push_provider_behavior(
      &mut identifier,
      eager,
      singleton,
      required_version,
      strict_version,
      tree_shaking_mode,
    );
    identifier.push(']');
    identifier
  }

  fn format_lib_ident(
    namespace: &str,
    share_scope: &ShareScope,
    layer: Option<&str>,
    name: &str,
  ) -> String {
    if layer.is_none() && matches!(share_scope, ShareScope::Single(_)) {
      format!("{namespace}/sharing/provide/{}/{name}", share_scope.key())
    } else {
      let identity_key = shared_identity_key(share_scope, name, layer);
      format!("{namespace}/sharing/provide/{identity_key}")
    }
  }

  #[allow(clippy::too_many_arguments)]
  pub fn new_enhanced(
    share_scope: ShareScope,
    name: String,
    version: ProvideVersion,
    request: String,
    eager: bool,
    singleton: Option<bool>,
    required_version: Option<ConsumeVersion>,
    strict_version: Option<bool>,
    layer: Option<String>,
    tree_shaking_mode: Option<String>,
    runtime_mode: RuntimeMode,
  ) -> Self {
    let namespace = module_identifier_namespace(runtime_mode);
    let readable_identifier =
      Self::format_readable_identifier(&share_scope, layer.as_deref(), &name, &version, &request);
    let identifier = Self::format_identifier(
      &readable_identifier,
      &share_scope,
      layer.as_deref(),
      &name,
      eager,
      singleton,
      required_version.as_ref(),
      strict_version,
      tree_shaking_mode.as_deref(),
    );
    let lib_ident = Self::format_lib_ident(namespace, &share_scope, layer.as_deref(), &name);
    let mut build_result = ModuleBuildResultState::default();
    build_result.get_mut().build_info_mut().strict = true;
    Self {
      identifier: ModuleIdentifier::from(identifier.as_ref()),
      lib_ident,
      readable_identifier,
      name,
      share_scope,
      version,
      request,
      eager,
      singleton,
      required_version,
      strict_version,
      layer,
      tree_shaking_mode,
      factory_meta: Default::default(),
      build_result,
    }
  }

  pub fn share_key(&self) -> &str {
    &self.name
  }

  pub(crate) fn shared_identity(&self) -> SharedIdentity {
    SharedIdentity::new(&self.share_scope, &self.name, self.layer.as_deref())
  }

  pub fn share_scope(&self) -> &ShareScope {
    &self.share_scope
  }

  pub fn singleton(&self) -> Option<bool> {
    self.singleton
  }

  pub fn version(&self) -> Option<&str> {
    match &self.version {
      ProvideVersion::Version(version) => Some(version),
      ProvideVersion::False => None,
    }
  }

  pub(crate) fn manifest_version(&self) -> &str {
    match &self.version {
      ProvideVersion::Version(version) => version,
      ProvideVersion::False => "0",
    }
  }
}

#[async_trait]
impl Module for ProvideSharedModule {
  impl_module_state!();

  fn identifier(&self) -> Identifier {
    self.identifier
  }

  fn size(&self, _source_type: Option<&SourceType>) -> f64 {
    42.0
  }

  fn module_type(&self) -> &ModuleType {
    &ModuleType::ProvideShared
  }

  fn source_types(&self, _module_graph: &ModuleGraph) -> &[SourceType] {
    &[SourceType::ShareInit]
  }

  fn readable_identifier(&self, context: &Context) -> Cow<'_, str> {
    let context = context.as_str();
    if context.is_empty() {
      return self.readable_identifier.as_str().into();
    }
    let name = contextify_request(context, &self.name);
    let request = contextify_request(context, &self.request);
    if matches!(name, Cow::Borrowed(_)) && matches!(request, Cow::Borrowed(_)) {
      return self.readable_identifier.as_str().into();
    }
    Self::format_readable_identifier(
      &self.share_scope,
      self.layer.as_deref(),
      &name,
      &self.version,
      &request,
    )
    .into()
  }

  fn relative_identifier(&self, context: &str) -> Cow<'_, str> {
    if context.is_empty() {
      return Cow::Borrowed(self.identifier.as_str());
    }
    let name = contextify_request(context, &self.name);
    let request = contextify_request(context, &self.request);
    if matches!(name, Cow::Borrowed(_)) && matches!(request, Cow::Borrowed(_)) {
      return Cow::Borrowed(self.identifier.as_str());
    }
    let readable = Self::format_readable_identifier(
      &self.share_scope,
      self.layer.as_deref(),
      &name,
      &self.version,
      &request,
    );
    Cow::Owned(Self::format_identifier(
      &readable,
      &self.share_scope,
      self.layer.as_deref(),
      &name,
      self.eager,
      self.singleton,
      self.required_version.as_ref(),
      self.strict_version,
      self.tree_shaking_mode.as_deref(),
    ))
  }

  fn push_relative_identifier(&self, context: &str, out: &mut String) {
    out.push_str(&self.relative_identifier(context));
  }

  fn lib_ident(&self, options: LibIdentOptions) -> Option<Cow<'_, str>> {
    if let Cow::Owned(relative_name) = contextify_request(options.context, &self.name) {
      let namespace = self
        .lib_ident
        .split_once('/')
        .map_or("webpack", |(ns, _)| ns);
      return Some(
        Self::format_lib_ident(
          namespace,
          &self.share_scope,
          self.layer.as_deref(),
          &relative_name,
        )
        .into(),
      );
    }
    Some(self.lib_ident.as_str().into())
  }

  fn get_layer(&self) -> Option<&ModuleLayer> {
    self.layer.as_ref()
  }

  fn build_cache_policy(&self, _options: &CompilerOptions) -> BuildCachePolicy {
    BuildCachePolicy::Enabled(Some(Etag::new(if self.eager { "1" } else { "0" })))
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
    let dep = BoxDependency::new(ProvideForSharedDependency::new(self.request.clone()));
    if self.eager {
      dependencies.push(dep);
    } else {
      let block = AsyncDependenciesBlock::new(self.identifier, None, None, vec![dep], None);
      blocks.push(Box::new(block));
    }

    self.build_result.get_mut().dependencies_block =
      DependenciesBlockData::new(dependencies, blocks);
    Ok(BoxModule::new(self))
  }

  // #[tracing::instrument("ProvideSharedModule::code_generation", skip_all, fields(identifier = ?self.identifier()))]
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
      .insert(RuntimeGlobals::INITIALIZE_SHARING);
    let factory = if self.eager {
      runtime_template.sync_module_factory(
        self
          .get_dependency_ids()
          .next()
          .expect("should have shared dependency"),
        &self.request,
        compilation,
      )
    } else {
      runtime_template.async_module_factory(&self.get_blocks()[0], &self.request, compilation)
    };
    code_generation_result
      .data_mut()
      .insert(CodeGenerationDataShareInit {
        items: vec![ShareInitData {
          share_scope: self.share_scope.clone(),
          init_stage: 10,
          init: DataInitInfo::ProvideSharedInfo(ProvideSharedInfo {
            name: self.name.clone(),
            version: self.version.clone(),
            factory,
            eager: self.eager,
            singleton: self.singleton,
            strict_version: self.strict_version,
            required_version: self.required_version.clone(),
            layer: self.layer.clone(),
            tree_shaking_mode: self.tree_shaking_mode.clone(),
          }),
        }],
      });
    Ok(code_generation_result)
  }

  async fn get_runtime_hash(
    &self,
    compilation: &Compilation,
    runtime: Option<&RuntimeSpec>,
  ) -> Result<RspackHashDigest> {
    let mut hasher = RspackHasher::from(&compilation.options.output);
    module_update_hash(self, &mut hasher, compilation, runtime);
    Ok(hasher.digest(&compilation.options.output.hash_digest))
  }
}

impl_empty_diagnosable_trait!(ProvideSharedModule);
