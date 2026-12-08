use rspack_collections::IdentifierMap;
use rspack_core::{
  BoxModule, ChunkUkey, Compilation, CompilationBuildModule, CompilationId, CompilationParams,
  CompilationRuntimeModule, CompilerCompilation, CompilerId, ModuleIdentifier, Plugin,
  RuntimeModule, SourceType,
};
use rspack_error::Result;
use rspack_hook::{plugin, plugin_hook};
use rspack_plugin_javascript::{JavascriptModulesUseSourceMap, JsPlugin};
use rspack_util::source_map::SourceMapKind;

pub struct SourceMapDevToolModuleOptionsPluginOptions {
  pub source_map_kind: SourceMapKind,
  pub module_filter: SourceMapModuleFilter,
}

#[derive(Debug, Default, Clone, Copy)]
pub enum SourceMapModuleFilter {
  #[default]
  All,
  NonCss,
  Css,
}

#[plugin]
#[derive(Debug)]
pub struct SourceMapDevToolModuleOptionsPlugin {
  source_map_kind: SourceMapKind,
  module_filter: SourceMapModuleFilter,
}

impl SourceMapDevToolModuleOptionsPlugin {
  pub fn new(options: SourceMapDevToolModuleOptionsPluginOptions) -> Self {
    Self::new_inner(options.source_map_kind, options.module_filter)
  }
}

#[plugin_hook(CompilerCompilation for SourceMapDevToolModuleOptionsPlugin)]
async fn compilation(
  &self,
  compilation: &mut Compilation,
  _params: &mut CompilationParams,
) -> Result<()> {
  JsPlugin::get_compilation_hooks_mut(compilation.id())
    .write()
    .await
    .use_source_map
    .tap(use_source_map::new(self));
  Ok(())
}

#[plugin_hook(JavascriptModulesUseSourceMap for SourceMapDevToolModuleOptionsPlugin)]
async fn use_source_map(
  &self,
  _compilation: &Compilation,
  _chunk_ukey: &ChunkUkey,
) -> Result<Option<bool>> {
  Ok(Some(true))
}

#[plugin_hook(CompilationBuildModule for SourceMapDevToolModuleOptionsPlugin)]
async fn build_module(
  &self,
  _compiler_id: CompilerId,
  _compilation_id: CompilationId,
  module: &mut BoxModule,
) -> Result<()> {
  let matches_filter = match self.module_filter {
    SourceMapModuleFilter::All => true,
    filter => {
      let is_css = SourceType::from(module.module_type()) == SourceType::Css;
      is_css == matches!(filter, SourceMapModuleFilter::Css)
    }
  };
  if matches_filter {
    module.build_result_mut().source_map_kind = self.source_map_kind;
  }
  Ok(())
}

#[plugin_hook(CompilationRuntimeModule for SourceMapDevToolModuleOptionsPlugin)]
async fn runtime_module(
  &self,
  _compilation: &Compilation,
  module_identifier: &ModuleIdentifier,
  _chunk: &ChunkUkey,
  runtime_modules: &mut IdentifierMap<Box<dyn RuntimeModule>>,
) -> Result<()> {
  let Some(runtime_module) = runtime_modules.get_mut(module_identifier) else {
    return Ok(());
  };
  runtime_module.set_source_map_kind(self.source_map_kind);
  Ok(())
}

impl Plugin for SourceMapDevToolModuleOptionsPlugin {
  fn name(&self) -> &'static str {
    "SourceMapDevToolModuleOptionsPlugin"
  }

  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    if !matches!(self.module_filter, SourceMapModuleFilter::Css) {
      ctx.compiler_hooks.compilation.tap(compilation::new(self));
      ctx
        .compilation_hooks
        .runtime_module
        .tap(runtime_module::new(self));
    }
    ctx
      .compilation_hooks
      .build_module
      .tap(build_module::new(self));
    Ok(())
  }
}
