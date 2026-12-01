use std::{
  sync::Arc,
  time::{Duration, Instant},
};

use cow_utils::CowUtils;
use pathdiff::diff_paths;
use rspack_core::{
  AssetEmittedInfo, AssetInfo, BuildModuleGraphArtifact, ChunkUkey, Compilation, CompilationAsset,
  CompilationId, CompilationOptimizeChunks, CompilationOptimizeDependencies, CompilationParams,
  CompilationProcessAssets, CompilerAssetEmitted, CompilerCompilation, DependencyType,
  ExportsInfoArtifact, ModuleIdentifier, ModuleType, NormalModuleFactoryParser, ParserAndGenerator,
  ParserOptions, Plugin, RuntimeCodeTemplate, RuntimeVariable, SideEffectsOptimizeArtifact,
  get_module_directives, get_module_hashbang,
  rspack_sources::{ConcatSource, RawStringSource, Source, SourceExt},
};
use rspack_error::{Diagnostic, Result, error};
use rspack_hash::RspackHasher;
use rspack_hook::{plugin, plugin_hook};
use rspack_paths::{Utf8Path, Utf8PathBuf};
use rspack_plugin_asset::AssetParserAndGenerator;
use rspack_plugin_externals::EsmNodeTargetPlugin;
use rspack_plugin_javascript::{
  BoxJavascriptParserPlugin, JavascriptModulesChunkHash, JavascriptModulesRender,
  JavascriptModulesRenderStartup, JsPlugin, RenderSource,
  parser_and_generator::JavaScriptParserAndGenerator,
};
use rspack_util::node_path::NodePath;

use crate::{
  asset::RslibAssetParserAndGenerator,
  css_import::{
    RslibCssImportFormat, chunk_belongs_to_non_esm_lib_css_import, clear_rslib_css_import,
    get_chunk_css_import_format, get_chunk_library_and_css_import_format,
    hash_css_chunks_for_entry, register_rslib_css_import, render_css_chunk_imports,
    replace_css_chunk_placeholders, sanitize_css_module_chunk_filenames,
    should_emit_cjs_css_default_export,
  },
  dyn_import_external::{
    ExportImportedDependencyTemplate, ImportDependencyTemplate, cutout_dyn_import_externals,
    cutout_star_re_export_externals,
  },
  hashbang_parser_plugin::HashbangParserPlugin,
  isolated_dts::{IsolatedDtsAsset, complete_isolated_dts_outputs},
  parser_plugin::RslibParserPlugin,
  react_directives_parser_plugin::ReactDirectivesParserPlugin,
  url_external::{ExternalURLDependencyTemplate, cutout_url_externals},
  worker_external::{ExternalWorkerDependencyTemplate, cutout_worker_externals},
};

#[derive(Debug, Clone)]
pub struct RslibPluginOptions {
  pub intercept_api_plugin: bool,
  pub force_node_shims: bool,
  pub auto_cjs_node_builtin: bool,
  pub emit_dts: Option<SwcEmitDtsOptions>,
}

#[derive(Debug, Clone)]
pub struct SwcEmitDtsOptions {
  pub root_dir: String,
  pub declaration_dir: String,
}

struct EmitIsolatedDtsAssetContext {
  compiler_root: Utf8PathBuf,
  resolved_root_dir: Utf8PathBuf,
  resolved_declaration_dir: Utf8PathBuf,
  output_path: Utf8PathBuf,
}

impl EmitIsolatedDtsAssetContext {
  fn new(compilation: &Compilation, emit_dts_options: &SwcEmitDtsOptions) -> Self {
    let compiler_root = compilation.options.context.as_path().to_path_buf();
    Self {
      resolved_root_dir: resolve_emit_dts_path(&compiler_root, &emit_dts_options.root_dir),
      resolved_declaration_dir: resolve_emit_dts_path(
        &compiler_root,
        &emit_dts_options.declaration_dir,
      ),
      output_path: compilation.options.output.path.clone(),
      compiler_root,
    }
  }
}

fn emit_isolated_dts_asset(
  compilation: &mut Compilation,
  context: &EmitIsolatedDtsAssetContext,
  dts: IsolatedDtsAsset,
) -> Result<()> {
  let IsolatedDtsAsset {
    resource_path,
    code,
  } = dts;
  let raw_resource_path = Utf8Path::new(&resource_path);
  // Cached isolated dts metadata stores resource paths relative to the compiler context.
  let resource_path = resolve_emit_dts_path(&context.compiler_root, &resource_path);
  // AssetInfo.source_filename is expected to be relative to the compilation context.
  let source_filename = if raw_resource_path.is_relative() {
    Some(
      raw_resource_path
        .as_str()
        .cow_replace('\\', "/")
        .into_owned(),
    )
  } else {
    diff_paths(
      resource_path.as_std_path(),
      context.compiler_root.as_std_path(),
    )
    .map(|path| path.to_string_lossy().cow_replace('\\', "/").into_owned())
  };
  let output_relative_path = resource_path
    .strip_prefix(&context.resolved_root_dir)
    .map_err(|_| {
      error!(
        "Failed to emit declaration files for {} because it is outside rootDir {}",
        resource_path, context.resolved_root_dir
      )
    })?;
  let declaration_file_path = context
    .resolved_declaration_dir
    .join(output_relative_path)
    .with_extension(match resource_path.extension() {
      Some("mts") => "d.mts",
      Some("cts") => "d.cts",
      _ => "d.ts",
    });
  let filename = diff_paths(
    declaration_file_path.as_std_path(),
    context.output_path.as_std_path(),
  )
    .ok_or_else(|| {
      error!(
        "Failed to emit declaration files for {} because declarationDir {} can not be relativized against output.path {}",
        resource_path, context.resolved_declaration_dir, context.output_path
      )
    })?
    .to_string_lossy()
    .cow_replace('\\', "/")
    .into_owned();

  compilation.emit_asset(
    filename,
    CompilationAsset::new(
      Some(RawStringSource::from(code).boxed()),
      AssetInfo {
        source_filename,
        ..Default::default()
      },
    ),
  );

  Ok(())
}

fn resolve_emit_dts_path(base: &Utf8Path, value: &str) -> Utf8PathBuf {
  let path = Utf8Path::new(value);
  if path.is_absolute() {
    path.to_path_buf().node_normalize()
  } else {
    base.node_join(path).node_normalize()
  }
}

#[derive(Debug)]
pub struct ProgressPluginStateInfo {
  pub value: String,
  pub time: Instant,
  pub duration: Option<Duration>,
}

#[plugin]
#[derive(Debug)]
pub struct RslibPlugin {
  options: RslibPluginOptions,
}

impl RslibPlugin {
  pub fn new(options: RslibPluginOptions) -> Self {
    Self::new_inner(options)
  }
}

#[plugin_hook(NormalModuleFactoryParser for RslibPlugin)]
async fn nmf_parser(
  &self,
  module_type: &ModuleType,
  parser: &mut Box<dyn ParserAndGenerator>,
  _parser_options: Option<&ParserOptions>,
) -> Result<()> {
  if let Some(parser) = parser.downcast_mut::<JavaScriptParserAndGenerator>() {
    if module_type.is_js_like() {
      parser.add_parser_plugin(Box::new(HashbangParserPlugin) as BoxJavascriptParserPlugin);
      parser.add_parser_plugin(Box::new(ReactDirectivesParserPlugin) as BoxJavascriptParserPlugin);
      parser.add_parser_plugin(
        Box::new(RslibParserPlugin::new(self.options.intercept_api_plugin))
          as BoxJavascriptParserPlugin,
      );
    }

    if module_type.is_js_esm() && self.options.force_node_shims {
      // force_node_shims means we want to handle CJS shims (__dirname/__filename) in ESM modules
      // So we use handle_cjs=true to enable __dirname/__filename handling
      parser.add_parser_plugin(Box::new(
        rspack_plugin_javascript::node_stuff_plugin::NodeStuffPlugin::new(true),
      ) as BoxJavascriptParserPlugin);
    }
  } else if parser.is::<AssetParserAndGenerator>() {
    // Wrap AssetParserAndGenerator to customize source types
    *parser = Box::new(RslibAssetParserAndGenerator(
      parser
        .downcast_ref::<AssetParserAndGenerator>()
        .expect("is AssetParser")
        .clone(),
    ))
  }

  Ok(())
}

#[plugin_hook(CompilerCompilation for RslibPlugin, stage=10)]
async fn compilation(
  &self,
  compilation: &mut Compilation,
  _params: &mut CompilationParams,
) -> Result<()> {
  let import_template = compilation.get_dependency_template(
    rspack_core::DependencyTemplateType::Dependency(DependencyType::DynamicImport),
  );
  compilation.set_dependency_template(
    rspack_core::DependencyTemplateType::Dependency(DependencyType::DynamicImport),
    Arc::new(ImportDependencyTemplate {
      template: import_template,
    }),
  );

  let worker_template = compilation.get_dependency_template(
    rspack_core::DependencyTemplateType::Dependency(DependencyType::NewWorker),
  );
  compilation.set_dependency_template(
    rspack_core::DependencyTemplateType::Dependency(DependencyType::NewWorker),
    Arc::new(ExternalWorkerDependencyTemplate {
      cutout_all_externals: true,
      template: worker_template,
    }),
  );

  let url_template = compilation.get_dependency_template(
    rspack_core::DependencyTemplateType::Dependency(DependencyType::NewUrl),
  );
  compilation.set_dependency_template(
    rspack_core::DependencyTemplateType::Dependency(DependencyType::NewUrl),
    Arc::new(ExternalURLDependencyTemplate {
      cutout_all_externals: true,
      template: url_template,
    }),
  );

  let export_template = compilation.get_dependency_template(
    rspack_core::DependencyTemplateType::Dependency(DependencyType::EsmExportImportedSpecifier),
  );
  compilation.set_dependency_template(
    rspack_core::DependencyTemplateType::Dependency(DependencyType::EsmExportImportedSpecifier),
    Arc::new(ExportImportedDependencyTemplate {
      template: export_template,
    }),
  );

  register_rslib_css_import(compilation.id());

  // Register render hook for hashbang, directives, and builtin CSS imports during chunk generation
  let hooks = JsPlugin::get_compilation_hooks_mut(compilation.id());
  let mut hooks = hooks.write().await;
  hooks.render.tap(render::new(self));
  hooks.render_startup.tap(render_startup::new(self));
  hooks.chunk_hash.tap(js_chunk_hash::new(self));
  drop(hooks);

  Ok(())
}

#[plugin_hook(JavascriptModulesRender for RslibPlugin)]
async fn render(
  &self,
  compilation: &Compilation,
  chunk_ukey: &ChunkUkey,
  render_source: &mut RenderSource,
  _runtime_template: &RuntimeCodeTemplate,
) -> Result<()> {
  // NOTE: This function handles hashbang, directives, and builtin CSS imports for non-modern-module library formats.
  // Similar logic exists in rspack_plugin_esm_library for `modern-module` format,
  // as that plugin's render path is used instead when ESM library plugin is enabled.
  let entry_modules = compilation
    .build_chunk_graph_artifact
    .chunk_graph
    .get_chunk_entry_modules(chunk_ukey);
  if entry_modules.is_empty() {
    return Ok(());
  }

  if matches!(
    get_chunk_css_import_format(compilation, chunk_ukey),
    Some(RslibCssImportFormat::EsmModule)
  ) && let Some(css_imports) = render_css_chunk_imports(chunk_ukey, compilation, true)
  {
    let original_source_str = render_source.source.source().into_string_lossy();
    let use_strict_prefix = "\"use strict\";\n";
    let mut source = ConcatSource::default();
    if let Some(rest) = original_source_str.strip_prefix(use_strict_prefix) {
      source.add(RawStringSource::from(use_strict_prefix));
      source.add(css_imports);
      source.add(RawStringSource::from(rest));
    } else {
      source.add(css_imports);
      source.add(render_source.source.clone());
    }
    render_source.source = source.boxed();
  }

  let module_graph = compilation.get_module_graph();

  for entry_module_id in &entry_modules {
    let hashbang = get_module_hashbang(module_graph, entry_module_id);
    let directives = get_module_directives(module_graph, entry_module_id);

    if hashbang.is_none() && directives.is_none() {
      continue;
    }

    let original_source_str = render_source.source.source().into_string_lossy();

    let mut new_source = ConcatSource::default();

    if let Some(hashbang) = hashbang {
      new_source.add(RawStringSource::from(format!("{hashbang}\n")));
    }

    if let Some(directives) = directives {
      let use_strict_prefix = "\"use strict\";\n";
      if let Some(rest) = original_source_str.strip_prefix(use_strict_prefix) {
        new_source.add(RawStringSource::from(use_strict_prefix));
        for directive in directives {
          new_source.add(RawStringSource::from(format!("{directive}\n")));
        }
        new_source.add(RawStringSource::from(rest));
      } else {
        for directive in directives {
          new_source.add(RawStringSource::from(format!("{directive}\n")));
        }
        new_source.add(render_source.source.clone());
      }
    } else {
      new_source.add(render_source.source.clone());
    }

    render_source.source = new_source.boxed();
    break;
  }

  Ok(())
}

#[plugin_hook(CompilationOptimizeDependencies for RslibPlugin)]
async fn optimize_dependencies(
  &self,
  compilation: &Compilation,
  _side_effects_optimize_artifact: &mut SideEffectsOptimizeArtifact,
  build_module_graph_artifact: &mut BuildModuleGraphArtifact,
  exports_info_artifact: &mut ExportsInfoArtifact,
  _diagnostics: &mut Vec<Diagnostic>,
) -> Result<Option<bool>> {
  cutout_dyn_import_externals(
    true,
    compilation.options.output.module,
    build_module_graph_artifact,
  );
  cutout_worker_externals(
    true,
    compilation.options.output.module,
    build_module_graph_artifact,
  );
  cutout_url_externals(
    true,
    compilation.options.output.module,
    build_module_graph_artifact,
  );
  cutout_star_re_export_externals(
    compilation,
    build_module_graph_artifact,
    exports_info_artifact,
  );

  Ok(None)
}

#[plugin_hook(CompilerAssetEmitted for RslibPlugin)]
async fn asset_emitted(
  &self,
  compilation: &Compilation,
  _filename: &str,
  info: &AssetEmittedInfo,
) -> Result<()> {
  use rspack_fs::FilePermissions;

  let content = info.source.source().into_string_lossy();
  if content.starts_with("#!") {
    let output_fs = &compilation.output_filesystem;
    let permissions = FilePermissions::from_mode(0o755);
    output_fs
      .set_permissions(&info.target_path, permissions)
      .await?;
  }
  Ok(())
}

#[plugin_hook(CompilationProcessAssets for RslibPlugin, stage = Compilation::PROCESS_ASSETS_STAGE_ADDITIONAL)]
async fn process_assets(&self, compilation: &mut Compilation) -> Result<()> {
  let Some(options) = &self.options.emit_dts else {
    return Ok(());
  };
  let mut dts_outputs = Vec::new();
  let mut module_resources = Vec::new();
  let module_graph = compilation.get_module_graph();
  for (_, module) in module_graph.modules() {
    let module = module.as_ref();
    if let Some(isolated_dts) = module.build_info().isolated_dts.as_deref() {
      dts_outputs.push(isolated_dts.clone());
    }
    if let Some(normal_module) = module.as_normal_module()
      && let Some(resource_path) = normal_module.resource_resolved_data().path()
    {
      module_resources.push(resource_path.node_normalize());
    }
  }
  if dts_outputs.is_empty() {
    return Ok(());
  }

  let dts_outputs =
    complete_isolated_dts_outputs(compilation, options, dts_outputs, module_resources).await?;
  compilation.extend_diagnostics(dts_outputs.diagnostics);
  let emit_context = EmitIsolatedDtsAssetContext::new(compilation, options);

  for dts in dts_outputs.assets {
    emit_isolated_dts_asset(compilation, &emit_context, dts)?;
  }

  Ok(())
}

#[plugin_hook(JavascriptModulesRenderStartup for RslibPlugin, stage = 10)]
async fn render_startup(
  &self,
  compilation: &Compilation,
  chunk_ukey: &ChunkUkey,
  module: &ModuleIdentifier,
  render_source: &mut RenderSource,
  runtime_template: &RuntimeCodeTemplate,
) -> Result<()> {
  let Some((library, format)) = get_chunk_library_and_css_import_format(compilation, chunk_ukey)
  else {
    return Ok(());
  };
  if matches!(format, RslibCssImportFormat::EsmModule) {
    return Ok(());
  }

  let css_imports = render_css_chunk_imports(chunk_ukey, compilation, false);
  let emit_css_default_export = should_emit_cjs_css_default_export(compilation, module, library);
  if css_imports.is_none() && !emit_css_default_export {
    return Ok(());
  }

  let mut source = ConcatSource::default();
  if let Some(css_imports) = css_imports {
    source.add(css_imports);
  }
  source.add(render_source.source.clone());
  if emit_css_default_export {
    let exports_name = runtime_template.render_runtime_variable(&RuntimeVariable::Exports);
    match format {
      RslibCssImportFormat::CommonJsStatic | RslibCssImportFormat::CommonJsCopy => {
        source.add(RawStringSource::from(format!(
          "exports[\"default\"] = {exports_name};\n"
        )));
      }
      RslibCssImportFormat::CommonJsAssign => {
        source.add(RawStringSource::from(format!(
          "if(!Object.prototype.hasOwnProperty.call({exports_name}, \"default\")) Object.defineProperty({exports_name}, \"default\", {{ value: {exports_name} }});\n"
        )));
      }
      RslibCssImportFormat::EsmModule => unreachable!(),
    }
  }
  render_source.source = source.boxed();
  Ok(())
}

#[plugin_hook(JavascriptModulesChunkHash for RslibPlugin)]
async fn js_chunk_hash(
  &self,
  compilation: &Compilation,
  chunk_ukey: &ChunkUkey,
  hasher: &mut RspackHasher,
) -> Result<()> {
  if get_chunk_css_import_format(compilation, chunk_ukey).is_some() {
    hash_css_chunks_for_entry(chunk_ukey, compilation, hasher);
  }
  Ok(())
}

#[plugin_hook(CompilationOptimizeChunks for RslibPlugin, stage = Compilation::OPTIMIZE_CHUNKS_STAGE_ADVANCED)]
async fn optimize_chunks(&self, compilation: &mut Compilation) -> Result<Option<bool>> {
  sanitize_css_module_chunk_filenames(compilation, chunk_belongs_to_non_esm_lib_css_import);
  Ok(None)
}

#[plugin_hook(CompilationProcessAssets for RslibPlugin, stage = Compilation::PROCESS_ASSETS_STAGE_AFTER_OPTIMIZE_HASH)]
async fn process_assets_css_import(&self, compilation: &mut Compilation) -> Result<()> {
  replace_css_chunk_placeholders(compilation)
}

impl Plugin for RslibPlugin {
  fn name(&self) -> &'static str {
    "rslib"
  }

  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx.compiler_hooks.compilation.tap(compilation::new(self));
    ctx
      .normal_module_factory_hooks
      .parser
      .tap(nmf_parser::new(self));

    ctx
      .compilation_hooks
      .optimize_dependencies
      .tap(optimize_dependencies::new(self));
    ctx
      .compilation_hooks
      .optimize_chunks
      .tap(optimize_chunks::new(self));

    ctx
      .compiler_hooks
      .asset_emitted
      .tap(asset_emitted::new(self));
    ctx
      .compilation_hooks
      .process_assets
      .tap(process_assets::new(self));
    ctx
      .compilation_hooks
      .process_assets
      .tap(process_assets_css_import::new(self));

    if self.options.auto_cjs_node_builtin {
      EsmNodeTargetPlugin::new().apply(ctx)?;
    }

    Ok(())
  }

  fn clear_cache(&self, id: CompilationId) {
    clear_rslib_css_import(id);
  }
}
