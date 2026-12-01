use cow_utils::CowUtils;
use rspack_core::{
  BuildMetaExportsType, Chunk, ChunkUkey, Compilation, ExportProvided, Filename, LibraryOptions,
  Module, ModuleGraph, ModuleIdentifier, SourceType, get_css_chunk_filename_template,
  rspack_sources::{ConcatSource, RawStringSource},
};
use rspack_error::Result;
use rspack_hash::{RspackHash, RspackHasher};
use rspack_plugin_runtime::{
  chunk_has_css, get_chunk_output_name, get_css_chunk_output_name, get_relative_path,
};
use rspack_util::json_stringify_str;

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

pub fn module_has_builtin_css(module: &dyn Module, module_graph: &ModuleGraph) -> bool {
  module
    .source_types(module_graph)
    .iter()
    .any(|t| matches!(t, SourceType::Css | SourceType::CssImport))
}

pub fn chunk_has_builtin_css(chunk_ukey: &ChunkUkey, compilation: &Compilation) -> bool {
  chunk_has_css(chunk_ukey, compilation)
    || compilation
      .build_chunk_graph_artifact
      .chunk_graph
      .has_chunk_module_by_source_type(
        chunk_ukey,
        SourceType::CssImport,
        compilation.get_module_graph(),
      )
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
        .get_chunk_modules_identifier(chunk_ukey)
        .iter()
        .any(|m| {
          module_graph.module_by_identifier(m).is_some_and(|module| {
            module.build_meta().is_css_module()
              && module_has_builtin_css(module.as_ref(), module_graph)
          })
        });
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

fn collect_css_chunks_for_entry(
  chunk_ukey: &ChunkUkey,
  compilation: &Compilation,
) -> Vec<ChunkUkey> {
  let chunk = compilation
    .build_chunk_graph_artifact
    .chunk_by_ukey
    .expect_get(chunk_ukey);
  chunk
    .get_all_initial_chunks(&compilation.build_chunk_graph_artifact.chunk_group_by_ukey)
    .into_iter()
    .filter(|c| chunk_has_builtin_css(c, compilation))
    .collect()
}

pub(crate) async fn render_css_chunk_imports(
  chunk_ukey: &ChunkUkey,
  compilation: &Compilation,
  is_esm: bool,
) -> Result<Option<ConcatSource>> {
  let css_chunks = collect_css_chunks_for_entry(chunk_ukey, compilation);
  if css_chunks.is_empty() {
    return Ok(None);
  }

  let chunk = compilation
    .build_chunk_graph_artifact
    .chunk_by_ukey
    .expect_get(chunk_ukey);
  let base_output_name = get_chunk_output_name(chunk, compilation).await?;
  let mut source = ConcatSource::default();
  for css_chunk_ukey in css_chunks {
    let css_chunk = compilation
      .build_chunk_graph_artifact
      .chunk_by_ukey
      .expect_get(&css_chunk_ukey);
    let css_output_name = get_css_chunk_output_name(css_chunk, compilation).await?;
    let import_path = json_stringify_str(&get_relative_path(&base_output_name, &css_output_name));
    let stmt = if is_esm {
      format!("import {import_path};\n")
    } else {
      format!("require({import_path});\n")
    };
    source.add(RawStringSource::from(stmt));
  }
  Ok(Some(source))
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
    || !module_has_builtin_css(boxed_module.as_ref(), module_graph)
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

pub(crate) fn hash_css_chunks_for_entry(
  chunk_ukey: &ChunkUkey,
  compilation: &Compilation,
  hasher: &mut RspackHasher,
) {
  let css_chunks = collect_css_chunks_for_entry(chunk_ukey, compilation);
  if css_chunks.is_empty() {
    return;
  }
  "rslib-css-import".hash(hasher);
  for css_chunk_ukey in css_chunks {
    let css_chunk = compilation
      .build_chunk_graph_artifact
      .chunk_by_ukey
      .expect_get(&css_chunk_ukey);
    css_chunk.id().map(|id| id.as_str()).hash(hasher);
    css_chunk.name_for_filename_template().hash(hasher);
    let template = get_css_chunk_filename_template(
      css_chunk,
      &compilation.options.output,
      &compilation.build_chunk_graph_artifact.chunk_group_by_ukey,
    );
    template.hash(hasher);
    if css_chunk_ukey != *chunk_ukey
      && (template.has_hash_placeholder()
        || template.has_content_hash_placeholder()
        || template
          .template()
          .is_some_and(|tpl| tpl.contains("[chunkhash")))
    {
      css_chunk.update_hash(hasher, compilation);
    }
  }
}
