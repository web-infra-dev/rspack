use std::fmt::Debug;

use rspack_core::{
  BoxModule, ChunkUkey, Compilation, CompilationParams, CompilationRenderManifest,
  CompilerCompilation, DependencyType, ManifestAssetType, ModuleExt, ModuleFactoryCreateData,
  ModuleType, NormalModule, NormalModuleCreateData, NormalModuleFactoryCreateModuleClass,
  ParserAndGenerator, Plugin, RenderManifestEntry, SourceType,
};
use rspack_error::{Diagnostic, Result};
use rspack_hook::{plugin, plugin_hook};

use crate::parser_and_generator::{AsyncWasmParserAndGenerator, CodeGenerationDataWasmFilename};

#[plugin]
#[derive(Debug, Default)]
pub struct AsyncWasmPlugin {}

#[plugin_hook(CompilerCompilation for AsyncWasmPlugin)]
async fn compilation(
  &self,
  compilation: &mut Compilation,
  params: &mut CompilationParams,
) -> Result<()> {
  compilation.set_dependency_factory(
    DependencyType::WasmImport,
    params.normal_module_factory.clone(),
  );
  compilation.set_dependency_factory(
    DependencyType::WasmExportImported,
    params.normal_module_factory.clone(),
  );
  Ok(())
}

#[plugin_hook(CompilationRenderManifest for AsyncWasmPlugin)]
async fn render_manifest(
  &self,
  compilation: &Compilation,
  chunk_ukey: &ChunkUkey,
  manifest: &mut Vec<RenderManifestEntry>,
  _diagnostics: &mut Vec<Diagnostic>,
) -> Result<()> {
  let chunk = compilation
    .build_chunk_graph_artifact
    .chunk_by_ukey
    .expect_get(chunk_ukey);
  let module_graph = compilation.get_module_graph();

  let modules = compilation
    .build_chunk_graph_artifact
    .chunk_graph
    .collect_chunk_modules(chunk_ukey, module_graph);

  for m in modules {
    if m.module_type() != &ModuleType::WasmAsync {
      continue;
    }
    let Some(source) = compilation
      .code_generation_results
      .get(&m.identifier(), Some(chunk.runtime()))
      .get(&SourceType::Wasm)
    else {
      continue;
    };

    let filename_data = compilation
      .code_generation_results
      .get(&m.identifier(), Some(chunk.runtime()))
      .data()
      .get::<CodeGenerationDataWasmFilename>()
      .expect("should have filename for async wasm module");
    let asset_info = filename_data
      .asset_info
      .clone()
      .with_asset_type(ManifestAssetType::Wasm);
    manifest.push(RenderManifestEntry {
      source: source.clone(),
      filename: filename_data.filename.clone(),
      has_filename: true,
      info: asset_info,
      auxiliary: false,
    })
  }

  Ok(())
}

#[plugin_hook(NormalModuleFactoryCreateModuleClass for AsyncWasmPlugin)]
fn create_module_class(
  &self,
  create_data: &mut Option<NormalModuleCreateData>,
  _resolve_data: &ModuleFactoryCreateData,
) -> Result<Option<BoxModule>> {
  let Some(data) = create_data.take_if(|data| data.module_type == ModuleType::WasmAsync) else {
    return Ok(None);
  };
  let id = NormalModule::create_identifier(&data, &[data.import_phase.as_str()]);
  Ok(Some(NormalModule::new(id, data).boxed()))
}

impl Plugin for AsyncWasmPlugin {
  fn name(&self) -> &'static str {
    "rspack.AsyncWebAssemblyModulesPlugin"
  }

  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx
      .normal_module_factory_hooks
      .tap_reusable_create_module_class(create_module_class::new(self));
    ctx.compiler_hooks.compilation.tap(compilation::new(self));
    ctx
      .compilation_hooks
      .render_manifest
      .tap(render_manifest::new(self));

    ctx.register_reusable_parser_and_generator_builder(
      ModuleType::WasmAsync,
      Box::new(move |_, _| Box::new(AsyncWasmParserAndGenerator) as Box<dyn ParserAndGenerator>),
    );

    Ok(())
  }
}
