use rspack_core::{
  BoxLoader, Context, ModuleFactoryCreateData, ModuleRuleUseLoader,
  NormalModuleFactoryResolveLoader, Plugin, Resolver,
};
use rspack_error::Result;
use rspack_hook::{plugin, plugin_hook};

#[cfg(not(target_family = "wasm"))]
mod host;
#[cfg(not(target_family = "wasm"))]
mod loader;

#[cfg(target_family = "wasm")]
#[plugin]
#[derive(Debug, Default)]
pub struct NativeLoaderPlugin;

#[cfg(not(target_family = "wasm"))]
#[plugin]
#[derive(Debug, Default)]
pub struct NativeLoaderPlugin {
  registry: std::sync::Arc<loader::Registry>,
}

impl Plugin for NativeLoaderPlugin {
  fn name(&self) -> &'static str {
    "NativeLoaderPlugin"
  }
  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx
      .normal_module_factory_hooks
      .resolve_loader
      .tap(resolve_loader::new(self));
    #[cfg(not(target_family = "wasm"))]
    ctx
      .compiler_hooks
      .this_compilation
      .tap(this_compilation::new(self));
    Ok(())
  }
}

#[cfg(not(target_family = "wasm"))]
use rspack_core::{Compilation, CompilationParams, CompilerThisCompilation};

#[cfg(not(target_family = "wasm"))]
#[plugin_hook(CompilerThisCompilation for NativeLoaderPlugin,tracing=false)]
async fn this_compilation(
  &self,
  compilation: &mut Compilation,
  _params: &mut CompilationParams,
) -> Result<()> {
  self.registry.start_compilation(compilation.compiler_id())
}

#[plugin_hook(NormalModuleFactoryResolveLoader for NativeLoaderPlugin,tracing=false)]
async fn resolve_loader(
  &self,
  context: &Context,
  resolver: &Resolver,
  rule: &ModuleRuleUseLoader,
  data: &mut ModuleFactoryCreateData,
) -> Result<Option<BoxLoader>> {
  let Some(request) = rule.loader.strip_prefix("native:") else {
    return Ok(None);
  };
  #[cfg(target_family = "wasm")]
  {
    let _ = (context, resolver, data);
    Err(rspack_error::error!(
      "native:{request} requires a native Rspack binding; WASI cannot load dynamic libraries"
    ))
  }
  #[cfg(not(target_family = "wasm"))]
  self
    .registry
    .resolve(context, resolver, request, rule, data)
    .await
    .map(Some)
}
