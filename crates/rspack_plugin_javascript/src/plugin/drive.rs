#![allow(clippy::too_many_arguments)]

use std::sync::Mutex;

use rspack_core::{
  AssetInfo, Chunk, ChunkInitFragments, ChunkUkey, Compilation, Module, ModuleIdentifier,
  ModuleRef, RuntimeCodeTemplate, RuntimeGlobals, rspack_sources::BoxSource,
};
use rspack_hash::RspackHasher;
use rspack_hook::define_hook;
use rspack_util::fx_hash::FxHashMap;
#[cfg(allocative)]
use rspack_util::rspack_allocative;

define_hook!(JavascriptModulesRenderChunk: Series(compilation: &Compilation, chunk_ukey: &ChunkUkey, source: &mut RenderSource, runtime_template: &RuntimeCodeTemplate));
define_hook!(JavascriptModulesRenderChunkContent: SeriesBail(compilation: &Compilation, chunk_ukey: &ChunkUkey, asset_info: &mut AssetInfo, runtime_template: &RuntimeCodeTemplate) -> RenderSource);
define_hook!(JavascriptModulesRender: Series(compilation: &Compilation, chunk_ukey: &ChunkUkey, source: &mut RenderSource, runtime_template: &RuntimeCodeTemplate));
define_hook!(JavascriptModulesRenderStartup: Series(compilation: &Compilation, chunk_ukey: &ChunkUkey, module: &ModuleIdentifier, source: &mut RenderSource, runtime_template: &RuntimeCodeTemplate));
define_hook!(JavascriptModulesRenderModuleContent: Series(compilation: &Compilation, chunk_ukey: &ChunkUkey,module: &dyn Module, source: &mut RenderSource, runtime_requirements: &mut RuntimeGlobals, init_fragments: &mut ChunkInitFragments, runtime_template: &RuntimeCodeTemplate),tracing=false);
define_hook!(JavascriptModulesRenderModuleContainer: Series(compilation: &Compilation, chunk_ukey: &ChunkUkey,module: &dyn Module, source: &mut RenderSource, init_fragments: &mut ChunkInitFragments, runtime_template: &RuntimeCodeTemplate),tracing=false);
define_hook!(JavascriptModulesRenderModulePackage: Series(compilation: &Compilation, chunk_ukey: &ChunkUkey, module: &dyn Module, source: &mut RenderSource, init_fragments: &mut ChunkInitFragments, runtime_template: &RuntimeCodeTemplate),tracing=false);
define_hook!(JavascriptModulesChunkHash: Series(compilation: &Compilation, chunk_ukey: &ChunkUkey, hasher: &mut RspackHasher), intercept = true);
define_hook!(JavascriptModulesInlineInRuntimeBailout: SeriesBail(compilation: &Compilation) -> String);
define_hook!(JavascriptModulesEmbedInRuntimeBailout: SeriesBail(compilation: &Compilation, module: &ModuleRef, chunk: &Chunk) -> String);
define_hook!(JavascriptModulesStrictRuntimeBailout: SeriesBail(compilation: &Compilation, chunk_ukey: &ChunkUkey) -> String);
define_hook!(JavascriptModulesUseSourceMap: SeriesBail(compilation: &Compilation, chunk_ukey: &ChunkUkey) -> bool);

#[derive(Debug, Default)]
#[cfg_attr(allocative, derive(rspack_allocative::Allocative))]
pub struct JavascriptModulesPluginHooks {
  #[cfg_attr(allocative, allocative(skip))]
  pub render_chunk: JavascriptModulesRenderChunkHook,
  #[cfg_attr(allocative, allocative(skip))]
  pub render_chunk_content: JavascriptModulesRenderChunkContentHook,
  #[cfg_attr(allocative, allocative(skip))]
  pub render: JavascriptModulesRenderHook,
  #[cfg_attr(allocative, allocative(skip))]
  pub render_startup: JavascriptModulesRenderStartupHook,
  #[cfg_attr(allocative, allocative(skip))]
  pub render_module_content: JavascriptModulesRenderModuleContentHook,
  #[cfg_attr(allocative, allocative(skip))]
  pub render_module_container: JavascriptModulesRenderModuleContainerHook,
  #[cfg_attr(allocative, allocative(skip))]
  pub render_module_package: JavascriptModulesRenderModulePackageHook,
  #[cfg_attr(allocative, allocative(skip))]
  pub chunk_hash: JavascriptModulesChunkHashHook,
  #[cfg_attr(allocative, allocative(skip))]
  pub inline_in_runtime_bailout: JavascriptModulesInlineInRuntimeBailoutHook,
  #[cfg_attr(allocative, allocative(skip))]
  pub embed_in_runtime_bailout: JavascriptModulesEmbedInRuntimeBailoutHook,
  #[cfg_attr(allocative, allocative(skip))]
  pub strict_runtime_bailout: JavascriptModulesStrictRuntimeBailoutHook,
  #[cfg_attr(allocative, allocative(skip))]
  pub use_source_map: JavascriptModulesUseSourceMapHook,
  #[cfg_attr(allocative, allocative(skip))]
  pub factory_minification: Option<FactoryMinification>,
}

#[derive(Debug, Default)]
pub struct FactoryMinification {
  pub(crate) chunks: Mutex<FxHashMap<ChunkUkey, RenderedModuleFactories>>,
  pub assets: Mutex<FxHashMap<String, RenderedFactoryAsset>>,
}

#[derive(Debug)]
pub struct RenderedModuleFactories {
  pub table: BoxSource,
  pub factories: Vec<BoxSource>,
  pub strict: bool,
}

#[derive(Debug)]
pub struct RenderedFactoryAsset {
  pub source: BoxSource,
  pub modules: RenderedModuleFactories,
}

#[derive(Debug)]
pub struct RenderSource {
  pub source: BoxSource,
}
