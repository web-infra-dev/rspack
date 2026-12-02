use rspack_core::{ChunkUkey, Compilation, Module, rspack_sources::BoxSource};
use rspack_hook::define_hook;

define_hook!(CssModulesRenderModulePackage: Series(compilation: &Compilation, chunk_ukey: &ChunkUkey, module: &dyn Module, source: &mut CssModulesRenderSource),tracing=false);
define_hook!(CssModulesRenderAutoPublicPath: Sync(compilation: &Compilation, output_path: &str, public_path: &mut String), tracing=false);

#[derive(Debug, Default)]
pub struct CssModulesPluginHooks {
  pub render_module_package: CssModulesRenderModulePackageHook,
  pub render_auto_public_path: CssModulesRenderAutoPublicPathHook,
}

#[derive(Debug)]
pub struct CssModulesRenderSource {
  pub source: BoxSource,
}
