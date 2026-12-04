use std::{borrow::Cow, sync::Arc};

use rspack_cacheable::{cacheable, cacheable_dyn};
use rspack_collections::{Identifiable, IdentifierMap, IdentifierSet};
use rspack_error::{Result, impl_empty_diagnosable_trait};
use rspack_hash::{RspackHash, RspackHashDigest, RspackHasher};
use rspack_sources::{OriginalSource, RawStringSource, SourceExt};

use crate::{
  BoxModule, BuildContext, CodeGenerationResultBuilder, Compilation, ConnectionState, Context,
  FactoryMetaStore, Module, ModuleBuildResultState, ModuleCodeGenerationContext, ModuleGraph,
  ModuleGraphCacheArtifact, ModuleIdentifier, ModuleType, NeedBuildContext, RuntimeGlobals,
  RuntimeSpec, SideEffectsStateArtifact, SourceType, impl_module_dependencies_block,
  impl_module_meta_info, module_declared_side_effect_free, module_update_hash,
};

#[cacheable]
#[derive(Debug)]
pub struct RawModule {
  source_str: String,
  identifier: ModuleIdentifier,
  readable_identifier: String,
  runtime_requirements: RuntimeGlobals,
  factory_meta: FactoryMetaStore,
  build_result: ModuleBuildResultState,
}

static RAW_MODULE_SOURCE_TYPES: &[SourceType] = &[SourceType::JavaScript];

impl RawModule {
  pub fn new(
    source_str: String,
    identifier: ModuleIdentifier,
    readable_identifier: String,
    runtime_requirements: RuntimeGlobals,
  ) -> Self {
    Self {
      source_str,
      identifier,
      readable_identifier,
      runtime_requirements,
      factory_meta: Default::default(),
      build_result: ModuleBuildResultState::default(),
    }
  }
}

impl Identifiable for RawModule {
  fn identifier(&self) -> ModuleIdentifier {
    self.identifier
  }
}

impl_module_dependencies_block!(RawModule);

#[cacheable_dyn]
#[async_trait::async_trait]
impl Module for RawModule {
  impl_module_meta_info!();

  fn module_type(&self) -> &ModuleType {
    &ModuleType::JsAuto
  }

  fn source_types(&self, _module_graph: &ModuleGraph) -> &[SourceType] {
    RAW_MODULE_SOURCE_TYPES
  }

  fn readable_identifier(&self, _context: &Context) -> Cow<'_, str> {
    Cow::Borrowed(&self.readable_identifier)
  }

  fn size(&self, _source_type: Option<&SourceType>) -> f64 {
    f64::max(1.0, self.source_str.len() as f64)
  }

  // #[tracing::instrument("RawModule::code_generation", skip_all, fields(identifier = ?self.identifier()))]
  async fn code_generation(
    &self,
    code_generation_context: &mut ModuleCodeGenerationContext,
  ) -> Result<CodeGenerationResultBuilder> {
    let mut cgr = CodeGenerationResultBuilder::default();
    code_generation_context
      .runtime_template
      .runtime_requirements_mut()
      .insert(self.runtime_requirements);
    if self.build_result.get().source_map_kind.enabled() {
      cgr.add(
        SourceType::JavaScript,
        OriginalSource::new(self.source_str.clone(), self.identifier.to_string()).boxed(),
      );
    } else {
      cgr.add(
        SourceType::JavaScript,
        RawStringSource::from(self.source_str.clone()).boxed(),
      );
    };
    Ok(cgr)
  }

  async fn get_runtime_hash(
    &self,
    compilation: &Compilation,
    runtime: Option<&RuntimeSpec>,
  ) -> Result<RspackHashDigest> {
    let mut hasher = RspackHasher::from(&compilation.options.output);
    self.source_str.hash(&mut hasher);
    module_update_hash(self, &mut hasher, compilation, runtime);
    Ok(hasher.digest(&compilation.options.output.hash_digest))
  }

  fn get_side_effects_connection_state(
    &self,
    _module_graph: &ModuleGraph,
    _module_graph_cache: &ModuleGraphCacheArtifact,
    _side_effects_state_artifact: &SideEffectsStateArtifact,
    _module_chain: &mut IdentifierSet,
    _connection_state_cache: &mut IdentifierMap<ConnectionState>,
  ) -> ConnectionState {
    if let Some(side_effect_free) = module_declared_side_effect_free(self) {
      return ConnectionState::Active(!side_effect_free);
    }
    ConnectionState::Active(true)
  }

  async fn need_build(&self, context: &NeedBuildContext<'_>) -> Result<bool> {
    Ok(context.force_build)
  }

  async fn build(
    mut self: Box<Self>,
    _build_context: Arc<BuildContext>,
    _compilation: Option<&Compilation>,
  ) -> Result<BoxModule> {
    let build_info = self.build_result.get_mut().build_info_mut();
    build_info.cacheable = true;
    build_info.strict = true;
    Ok(BoxModule::new(self))
  }
}

impl_empty_diagnosable_trait!(RawModule);
