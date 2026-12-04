use std::{borrow::Cow, sync::Arc};

use async_trait::async_trait;
use rspack_cacheable::{cacheable, cacheable_dyn};
use rspack_collections::{Identifiable, Identifier};
use rspack_core::{
  BoxDependency, BoxModule, BuildContext, ChunkGraph, ChunkUkey, CodeGenerationResultBuilder,
  Compilation, Context, DependenciesBlock, DependenciesBlockData, FactoryMetaStore,
  LibIdentOptions, Module, ModuleArgument, ModuleBuildResultState, ModuleCodeGenerationContext,
  ModuleGraph, ModuleIdentifier, ModuleType, NeedBuildContext, RuntimeGlobals, RuntimeSpec,
  SourceType, impl_module_dependencies_block, impl_module_meta_info, module_update_hash,
  rspack_sources::{RawStringSource, SourceExt},
  runtime_mode::RuntimeMode,
};
use rspack_error::{Result, impl_empty_diagnosable_trait};
use rspack_hash::{RspackHashDigest, RspackHasher};
use rspack_util::itoa;

use super::fallback_item_dependency::FallbackItemDependency;
use crate::utils::{json_stringify, module_identifier_namespace};

#[cacheable]
#[derive(Debug)]
pub struct FallbackModule {
  identifier: ModuleIdentifier,
  readable_identifier: String,
  lib_ident: String,
  requests: Vec<String>,
  factory_meta: FactoryMetaStore,
  build_result: ModuleBuildResultState,
}

impl FallbackModule {
  pub fn new(requests: Vec<String>, runtime_mode: RuntimeMode) -> Self {
    let identifier = format!("fallback {}", requests.join(" "));
    let mut requests_len_buffer = itoa::Buffer::new();
    let requests_len_minus_one = requests_len_buffer.format(requests.len() - 1);
    let namespace = module_identifier_namespace(runtime_mode);
    let lib_ident = format!(
      "{namespace}/container/fallback/{}/and {} more",
      requests
        .first()
        .expect("should have at one more requests in FallbackModule"),
      requests_len_minus_one
    );
    Self {
      identifier: ModuleIdentifier::from(identifier.as_str()),
      readable_identifier: identifier,
      lib_ident,
      requests,
      factory_meta: Default::default(),
      build_result: ModuleBuildResultState::default(),
    }
  }
}

impl Identifiable for FallbackModule {
  fn identifier(&self) -> Identifier {
    self.identifier
  }
}

impl_module_dependencies_block!(FallbackModule);

#[cacheable_dyn]
#[async_trait]
impl Module for FallbackModule {
  impl_module_meta_info!();

  fn size(&self, _source_type: Option<&SourceType>) -> f64 {
    self.requests.len() as f64 * 5.0 + 42.0
  }

  fn module_type(&self) -> &ModuleType {
    &ModuleType::Fallback
  }

  fn source_types(&self, _module_graph: &ModuleGraph) -> &[SourceType] {
    &[SourceType::JavaScript]
  }

  fn readable_identifier(&self, _context: &Context) -> Cow<'_, str> {
    self.readable_identifier.as_str().into()
  }

  fn lib_ident(&self, _options: LibIdentOptions) -> Option<Cow<'_, str>> {
    Some(self.lib_ident.as_str().into())
  }

  fn chunk_condition(&self, chunk: &ChunkUkey, compilation: &Compilation) -> Option<bool> {
    Some(
      compilation
        .build_chunk_graph_artifact
        .chunk_graph
        .get_number_of_entry_modules(chunk)
        > 0,
    )
  }

  async fn need_build(&self, context: &NeedBuildContext<'_>) -> Result<bool> {
    Ok(context.force_build)
  }

  async fn build(
    mut self: Box<Self>,
    _build_context: Arc<BuildContext>,
    _: Option<&Compilation>,
  ) -> Result<BoxModule> {
    let mut dependencies: Vec<BoxDependency> = Vec::new();
    for request in &self.requests {
      dependencies.push(BoxDependency::new(FallbackItemDependency::new(
        request.clone(),
      )))
    }

    let build_result = self.build_result.get_mut();
    build_result.dependencies_block =
      DependenciesBlockData::new(dependencies.into_iter().map(Into::into).collect(), vec![]);
    build_result.build_info_mut().strict = true;
    Ok(BoxModule::new(self))
  }

  // #[tracing::instrument("FallbackModule::code_generation", skip_all, fields(identifier = ?self.identifier()))]
  async fn code_generation(
    &self,
    code_generation_context: &mut ModuleCodeGenerationContext,
  ) -> Result<CodeGenerationResultBuilder> {
    let ModuleCodeGenerationContext {
      compilation,
      runtime_template,
      ..
    } = code_generation_context;
    let mut codegen = CodeGenerationResultBuilder::default();
    let module_graph = compilation.get_module_graph();
    let ids: Vec<_> = self
      .get_dependency_ids()
      .filter_map(|dep| module_graph.get_module_by_dependency_id(dep))
      .filter_map(|module| {
        ChunkGraph::get_module_id(&compilation.module_ids_artifact, module.identifier())
      })
      .collect();
    let code = format!(
      r#"
var ids = {ids};
var error, result, i = 0;
var loop = function(next) {{
  while(i < ids.length) {{
    try {{ next = {require}(ids[i++]); }} catch(e) {{ return handleError(e); }}
    if(next) return next.then ? next.then(handleResult, handleError) : handleResult(next);
  }}
  if(error) throw error;
}};
var handleResult = function(result) {{
  if(result) return result;
  return loop();
}};
var handleError = function(e) {{
  error = e;
  return loop();
}};
{module}.exports = loop();
"#,
      module = runtime_template.render_module_argument(ModuleArgument::Module),
      ids = json_stringify(&ids),
      require = runtime_template.render_runtime_globals(&RuntimeGlobals::REQUIRE),
    );
    codegen.add(SourceType::JavaScript, RawStringSource::from(code).boxed());
    Ok(codegen)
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

impl_empty_diagnosable_trait!(FallbackModule);
