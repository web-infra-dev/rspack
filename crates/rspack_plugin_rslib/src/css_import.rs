use std::{path::Path, sync::LazyLock};

use cow_utils::CowUtils;
use pathdiff::diff_paths;
use rspack_core::{
  BuildMetaExportsType, ChunkUkey, Compilation, CompilationId, ExportProvided, Filename,
  LibraryOptions, ManifestAssetType, Module, ModuleGraph, ModuleIdentifier, SourceType,
  get_css_chunk_filename_template,
  rspack_sources::{ConcatSource, RawStringSource, ReplaceSource, Source},
};
use rspack_error::{Result, error};
use rspack_hash::{RspackHash, RspackHasher};
use rspack_util::{
  fx_hash::{FxDashSet, FxHashMap, FxIndexSet},
  placeholder::PlaceholderFinder,
};

pub const RSLIB_CSS_CHUNK_PLACEHOLDER_PREFIX: &str = "__RSPACK_RSLIB_CSS_CHUNK_";

static RSLIB_CSS_IMPORT_COMPILATIONS: LazyLock<FxDashSet<CompilationId>> =
  LazyLock::new(FxDashSet::default);

static RSPACK_RSLIB_CSS_CHUNK_PLACEHOLDER: LazyLock<PlaceholderFinder> =
  LazyLock::new(|| PlaceholderFinder::new(RSLIB_CSS_CHUNK_PLACEHOLDER_PREFIX));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RslibCssImportFormat {
  EsmModule,
  CommonJsCopy,
  CommonJsStatic,
  CommonJsAssign,
}

pub(crate) fn register_rslib_css_import(id: CompilationId) {
  RSLIB_CSS_IMPORT_COMPILATIONS.insert(id);
}

pub(crate) fn clear_rslib_css_import(id: CompilationId) {
  RSLIB_CSS_IMPORT_COMPILATIONS.remove(&id);
}

pub fn is_rslib_css_import_enabled(id: CompilationId) -> bool {
  RSLIB_CSS_IMPORT_COMPILATIONS.contains(&id)
}

pub fn render_css_chunk_placeholder(chunk_id: &str) -> String {
  format!("{RSLIB_CSS_CHUNK_PLACEHOLDER_PREFIX}{chunk_id}")
}

pub fn module_has_builtin_css(module: &dyn Module, module_graph: &ModuleGraph) -> bool {
  module
    .source_types(module_graph)
    .iter()
    .any(|t| matches!(t, SourceType::Css | SourceType::CssImport))
}

pub fn chunk_has_builtin_css(chunk_ukey: &ChunkUkey, compilation: &Compilation) -> bool {
  let chunk_graph = &compilation.build_chunk_graph_artifact.chunk_graph;
  let module_graph = compilation.get_module_graph();
  chunk_graph.has_chunk_module_by_source_type(chunk_ukey, SourceType::Css, module_graph)
    || chunk_graph.has_chunk_module_by_source_type(chunk_ukey, SourceType::CssImport, module_graph)
}

fn is_css_import_library_type(library_type: &str) -> bool {
  matches!(
    library_type,
    "modern-module" | "module" | "commonjs" | "commonjs2" | "commonjs-module" | "commonjs-static"
  )
}

fn get_chunk_library_options<'a>(
  compilation: &'a Compilation,
  chunk_ukey: &ChunkUkey,
) -> Option<&'a LibraryOptions> {
  if compilation
    .build_chunk_graph_artifact
    .chunk_graph
    .get_number_of_entry_modules(chunk_ukey)
    == 0
  {
    return None;
  }
  let chunk = compilation
    .build_chunk_graph_artifact
    .chunk_by_ukey
    .expect_get(chunk_ukey);
  chunk
    .get_entry_options(&compilation.build_chunk_graph_artifact.chunk_group_by_ukey)
    .and_then(|options| options.library.as_ref())
    .or(compilation.options.output.library.as_ref())
}

pub(crate) fn get_chunk_library_and_css_import_format<'a>(
  compilation: &'a Compilation,
  chunk_ukey: &ChunkUkey,
) -> Option<(&'a LibraryOptions, RslibCssImportFormat)> {
  let library = get_chunk_library_options(compilation, chunk_ukey)?;
  let format = match library.library_type.as_str() {
    "module" => RslibCssImportFormat::EsmModule,
    "commonjs" => RslibCssImportFormat::CommonJsCopy,
    "commonjs-static" => RslibCssImportFormat::CommonJsStatic,
    "commonjs2" | "commonjs-module" => RslibCssImportFormat::CommonJsAssign,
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

fn chunk_belongs_to_css_import_library(compilation: &Compilation, chunk_ukey: &ChunkUkey) -> bool {
  if let Some(library) = get_chunk_library_options(compilation, chunk_ukey) {
    return is_css_import_library_type(&library.library_type);
  }

  let chunk = compilation
    .build_chunk_graph_artifact
    .chunk_by_ukey
    .expect_get(chunk_ukey);
  let mut has_initial_group = false;
  for group_ukey in chunk.groups() {
    let group = compilation
      .build_chunk_graph_artifact
      .chunk_group_by_ukey
      .expect_get(group_ukey);
    if group.is_initial() {
      has_initial_group = true;
      if get_chunk_library_options(compilation, &group.get_entrypoint_chunk())
        .is_some_and(|l| is_css_import_library_type(&l.library_type))
      {
        return true;
      }
    }
  }
  if has_initial_group {
    return false;
  }

  compilation
    .options
    .output
    .library
    .as_ref()
    .is_some_and(|l| is_css_import_library_type(&l.library_type))
}

/// Rename trailing `.module` / `.modules` segments to `_module` / `_modules` so
/// downstream bundlers do not re-process emitted CSS assets as CSS Modules.
pub fn sanitize_css_module_chunk_name(name: &str) -> Option<String> {
  if let Some(prefix) = name.strip_suffix(".module") {
    Some(format!("{prefix}_module"))
  } else if let Some(prefix) = name.strip_suffix(".modules") {
    Some(format!("{prefix}_modules"))
  } else {
    None
  }
}

fn extract_template_extension(tpl: &str) -> Option<&str> {
  let idx = tpl.rfind('.')?;
  if idx == 0 || idx + 1 >= tpl.len() {
    return None;
  }
  let ext = &tpl[idx..];
  (!ext[1..].contains(['[', ']'])).then_some(ext)
}

pub fn derive_css_filename_template(base_template: &Filename, css_base_name: &str) -> Filename {
  if let Some(tpl) = base_template.template() {
    if tpl.contains("[name]") {
      return Filename::from(tpl.cow_replace("[name]", css_base_name).into_owned());
    }
    let ext = extract_template_extension(tpl).unwrap_or(".css");
    return Filename::from(format!("{css_base_name}{ext}"));
  }
  Filename::from(format!("{css_base_name}.css"))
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
        || !chunk_belongs_to_css_import_library(compilation, chunk_ukey)
      {
        return None;
      }
      let chunk_name = chunk.name()?;
      let sanitized = sanitize_css_module_chunk_name(chunk_name)?;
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
      Some((
        *chunk_ukey,
        derive_css_filename_template(base_template, &sanitized),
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
) -> FxIndexSet<ChunkUkey> {
  let mut css_chunks = FxIndexSet::default();
  let chunk = compilation
    .build_chunk_graph_artifact
    .chunk_by_ukey
    .expect_get(chunk_ukey);
  for group_ukey in chunk.groups() {
    let group = compilation
      .build_chunk_graph_artifact
      .chunk_group_by_ukey
      .expect_get(group_ukey);
    if !group.is_initial() || group.get_entrypoint_chunk() != *chunk_ukey {
      continue;
    }
    for &c in &group.chunks {
      if chunk_has_builtin_css(&c, compilation) {
        css_chunks.insert(c);
      }
    }
  }
  if chunk_has_builtin_css(chunk_ukey, compilation) {
    css_chunks.insert(*chunk_ukey);
  }
  css_chunks
}

pub(crate) fn render_css_chunk_imports(
  chunk_ukey: &ChunkUkey,
  compilation: &Compilation,
  is_esm: bool,
) -> Option<ConcatSource> {
  let css_chunks = collect_css_chunks_for_entry(chunk_ukey, compilation);
  if css_chunks.is_empty() {
    return None;
  }

  let mut source = ConcatSource::default();
  for css_chunk_ukey in css_chunks {
    let css_chunk = compilation
      .build_chunk_graph_artifact
      .chunk_by_ukey
      .expect_get(&css_chunk_ukey);
    let placeholder = render_css_chunk_placeholder(css_chunk.expect_id().as_str());
    let stmt = if is_esm {
      format!("import \"{placeholder}\";\n")
    } else {
      format!("require(\"{placeholder}\");\n")
    };
    source.add(RawStringSource::from(stmt));
  }
  Some(source)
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
  let has_provided_default = exports_info.exports().values().any(|export_info| {
    export_info.name().is_some_and(|name| name == "default")
      && !matches!(export_info.provided(), Some(ExportProvided::NotProvided))
  });
  !has_provided_default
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
    if let Some(tpl) = css_chunk.css_filename_template() {
      tpl.hash(hasher);
    }
  }
}

fn resolve_css_chunk_import_path(
  compilation: &Compilation,
  chunk_ids_to_ukey: &FxHashMap<String, ChunkUkey>,
  chunk_id: &str,
  output_path: &Path,
  self_path: &Path,
) -> Result<String> {
  let Some(chunk) = chunk_ids_to_ukey.get(chunk_id).map(|chunk_ukey| {
    compilation
      .build_chunk_graph_artifact
      .chunk_by_ukey
      .expect_get(chunk_ukey)
  }) else {
    return Err(error!(
      "chunk_id '{chunk_id}' not found when resolving CSS import path"
    ));
  };

  let files = chunk
    .files()
    .iter()
    .filter(|f| {
      compilation
        .assets()
        .get(*f)
        .is_some_and(|asset| asset.get_info().asset_type == ManifestAssetType::Css)
    })
    .collect::<Vec<_>>();
  if files.len() > 1 {
    return Err(error!(
      "chunk has more than one css file: {files:?}, which is not supported by RslibPlugin CSS import emission"
    ));
  }
  let Some(css_file) = files.first() else {
    return Err(error!("chunk {chunk_id} should have at least one css file"));
  };
  let chunk_path = output_path.join(css_file);
  let relative = diff_paths(&chunk_path, self_path).ok_or_else(|| {
    error!(
      "Failed to compute relative CSS import path from {} to {}",
      self_path.display(),
      chunk_path.display()
    )
  })?;
  let relative = relative
    .to_string_lossy()
    .cow_replace('\\', "/")
    .into_owned();
  Ok(
    if relative.starts_with("./") || relative.starts_with("../") {
      relative
    } else {
      format!("./{relative}")
    },
  )
}

pub(crate) fn replace_css_chunk_placeholders(compilation: &mut Compilation) -> Result<()> {
  let mut chunk_ids_to_ukey: Option<FxHashMap<String, ChunkUkey>> = None;
  let mut replaced = vec![];
  let output_path = compilation.options.output.path.as_std_path();

  for (asset_name, asset) in compilation.assets() {
    if asset.get_info().asset_type != ManifestAssetType::JavaScript {
      continue;
    }
    let Some(source) = asset.get_source() else {
      continue;
    };
    let content = source.source().into_string_lossy();
    let matches = RSPACK_RSLIB_CSS_CHUNK_PLACEHOLDER
      .find_all(&content, |rest| {
        let len = rest
          .bytes()
          .take_while(|b| !matches!(b, b'\'' | b'"' | b'\\'))
          .count();
        (len > 0).then(|| (len, &rest[..len]))
      })
      .collect::<Vec<_>>();
    if matches.is_empty() {
      continue;
    }

    let chunk_ids = chunk_ids_to_ukey.get_or_insert_with(|| {
      compilation
        .build_chunk_graph_artifact
        .chunk_by_ukey
        .iter()
        .filter_map(|(ukey, chunk)| Some((chunk.id()?.to_string(), *ukey)))
        .collect()
    });

    let mut replace_source = ReplaceSource::new(source.clone());
    let mut self_path = output_path.join(asset_name);
    self_path.pop();

    for (range, chunk_id) in matches {
      let import_path = resolve_css_chunk_import_path(
        compilation,
        chunk_ids,
        chunk_id,
        output_path,
        self_path.as_path(),
      )?;
      replace_source.replace(range.start as u32, range.end as u32, import_path, None);
    }

    replaced.push((asset_name.clone(), replace_source));
  }

  for (asset_name, replace_source) in replaced {
    compilation
      .assets_mut()
      .get_mut(&asset_name)
      .expect("should have asset")
      .set_source(Some(std::sync::Arc::new(replace_source)));
  }

  Ok(())
}
