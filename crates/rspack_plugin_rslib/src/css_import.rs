use cow_utils::CowUtils;
use rspack_core::{
  BuildMetaExportsType, Chunk, ChunkUkey, Compilation, ExportProvided, Filename, LibraryOptions,
  ModuleIdentifier, SourceType, get_css_chunk_filename_template,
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

fn is_css_import_library_type(library_type: &str) -> bool {
  matches!(
    library_type,
    "modern-module" | "module" | "commonjs" | "commonjs2" | "commonjs-module" | "commonjs-static"
  )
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

/// Rename trailing `.module` / `.modules` segments to `_module` / `_modules` so
/// downstream bundlers do not re-process emitted CSS assets as CSS Modules.
fn sanitize_css_module_chunk_name(name: &str) -> Option<String> {
  if let Some(prefix) = name.strip_suffix(".module") {
    Some(format!("{prefix}_module"))
  } else if let Some(prefix) = name.strip_suffix(".modules") {
    Some(format!("{prefix}_modules"))
  } else {
    None
  }
}

pub(crate) fn sanitize_css_module_chunk_filenames(compilation: &mut Compilation) {
  let module_graph = compilation.get_module_graph();
  let chunk_graph = &compilation.build_chunk_graph_artifact.chunk_graph;
  let updates = compilation
    .build_chunk_graph_artifact
    .chunk_by_ukey
    .iter()
    .filter_map(|(chunk_ukey, chunk)| {
      if chunk.css_filename_template().is_some()
        || !chunk_library_options(compilation, chunk)
          .is_some_and(|l| is_css_import_library_type(&l.library_type))
      {
        return None;
      }
      let sanitized = sanitize_css_module_chunk_name(chunk.name()?)?;
      let has_css_module = chunk_graph
        .get_chunk_modules_by_source_type(chunk_ukey, SourceType::Css, module_graph)
        .iter()
        .any(|module| module.build_meta().is_css_module());
      if !has_css_module {
        return None;
      }
      let base_template = get_css_chunk_filename_template(
        chunk,
        &compilation.options.output,
        &compilation.build_chunk_graph_artifact.chunk_group_by_ukey,
      );
      let tpl = base_template.template()?;
      if !tpl.contains("[name]") {
        return None;
      }
      Some((
        *chunk_ukey,
        Filename::from(tpl.cow_replace("[name]", &sanitized).into_owned()),
      ))
    })
    .collect::<Vec<_>>();

  for (chunk_ukey, template) in updates {
    compilation
      .build_chunk_graph_artifact
      .chunk_by_ukey
      .expect_get_mut(&chunk_ukey)
      .set_css_filename_template(Some(template));
  }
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
