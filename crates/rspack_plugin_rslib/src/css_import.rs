use rspack_core::{
  BuildMetaExportsType, Chunk, ChunkUkey, Compilation, ExportProvided, LibraryOptions,
  ModuleIdentifier,
};
use rspack_plugin_css::CssPlugin;

use crate::plugin::RSLIB_PLUGIN_NAME;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RslibCssImportFormat {
  EsmModule,
  CommonJsExports,
  CommonJsModuleExports,
}

pub fn is_rslib_css_import_enabled(compilation: &Compilation) -> bool {
  compilation
    .plugin_driver
    .plugins
    .iter()
    .any(|plugin| plugin.name() == RSLIB_PLUGIN_NAME)
}

fn chunk_library_options<'a>(
  compilation: &'a Compilation,
  chunk: &Chunk,
) -> Option<&'a LibraryOptions> {
  chunk
    .get_entry_options(&compilation.build_chunk_graph_artifact.chunk_group_by_ukey)
    .and_then(|options| options.library.as_ref())
    .or(compilation.options.output.library.as_ref())
}

pub(crate) fn get_chunk_library_and_css_import_format<'a>(
  compilation: &'a Compilation,
  chunk_ukey: &ChunkUkey,
) -> Option<(&'a LibraryOptions, RslibCssImportFormat)> {
  let chunk = compilation
    .build_chunk_graph_artifact
    .chunk_by_ukey
    .expect_get(chunk_ukey);
  if !chunk.has_entry_module(&compilation.build_chunk_graph_artifact.chunk_graph) {
    return None;
  }
  let library = chunk_library_options(compilation, chunk)?;
  let format = match library.library_type.as_str() {
    "module" => RslibCssImportFormat::EsmModule,
    "commonjs" | "commonjs-static" => RslibCssImportFormat::CommonJsExports,
    "commonjs2" | "commonjs-module" => RslibCssImportFormat::CommonJsModuleExports,
    _ => return None,
  };
  Some((library, format))
}

pub(crate) fn get_chunk_css_import_format(
  compilation: &Compilation,
  chunk_ukey: &ChunkUkey,
) -> Option<RslibCssImportFormat> {
  get_chunk_library_and_css_import_format(compilation, chunk_ukey).map(|(_, format)| format)
}

pub(crate) fn should_emit_cjs_css_default_export(
  compilation: &Compilation,
  module: &ModuleIdentifier,
  library: &LibraryOptions,
) -> bool {
  if library.name.is_some() || library.export.is_some() {
    return false;
  }
  let module_graph = compilation.get_module_graph();
  let Some(boxed_module) = module_graph.module_by_identifier(module) else {
    return false;
  };
  let meta = boxed_module.build_meta();
  if !meta.is_css_module()
    || meta.exports_type != BuildMetaExportsType::Default
    || !CssPlugin::module_has_css(boxed_module.as_ref(), module_graph)
  {
    return false;
  }
  let exports_info = compilation
    .exports_info_artifact
    .get_exports_info_data(module);
  !matches!(
    exports_info.is_export_provided(&compilation.exports_info_artifact, &["default".into()]),
    Some(ExportProvided::Provided)
  )
}
