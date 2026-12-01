use rspack_core::{ChunkUkey, Compilation, Module, ModuleIdentifier, rspack_sources::BoxSource};
use rspack_error::Diagnostic;
use rspack_hook::define_hook;

define_hook!(CssModulesRenderModulePackage: Series(compilation: &Compilation, chunk_ukey: &ChunkUkey, module: &dyn Module, source: &mut CssModulesRenderSource),tracing=false);
define_hook!(
  CssModulesOrderModules: SeriesBail(
    compilation: &Compilation,
    chunk_ukey: &ChunkUkey,
    css_import_modules: &[ModuleIdentifier],
    css_modules: &[ModuleIdentifier],
    output_path: Option<&str>,
  ) -> CssModulesOrderedModules,
  tracing = false
);

#[derive(Debug, Default)]
pub struct CssModulesPluginHooks {
  pub render_module_package: CssModulesRenderModulePackageHook,
  pub order_modules: CssModulesOrderModulesHook,
}

#[derive(Debug)]
pub struct CssModulesRenderSource {
  pub source: BoxSource,
}

#[derive(Debug)]
pub struct CssModulesOrderedModules {
  pub modules: Vec<ModuleIdentifier>,
  pub diagnostics: Vec<Diagnostic>,
  pub conflict_hash_ids: Vec<ModuleIdentifier>,
}
