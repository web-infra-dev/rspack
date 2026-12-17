use std::sync::{Arc, OnceLock};

use rspack_collections::IdentifierSet;
use rspack_core::{
  Compilation, CompilationOptimizeDependencies, CompilationParams, CompilationProcessAssets,
  CompilerCompilation, DependencyType, ExportsInfoArtifact, FactoryMeta, ModuleFactoryCreateData,
  ModuleType, NormalModuleFactoryBeforeResolve, NormalModuleFactoryParser, ParserAndGenerator,
  ParserOptions, Plugin, SideEffectsOptimizeArtifact, build_module_graph::BuildModuleGraphArtifact,
  module_declared_side_effect_free,
};
use rspack_error::{Diagnostic, Result};
use rspack_hook::{plugin, plugin_hook};
use rspack_plugin_javascript::{
  BoxJavascriptParserPlugin, parser_and_generator::JavaScriptParserAndGenerator,
};

use crate::{
  dependency::{
    ImportDependencyTemplate, MockMethodDependencyTemplate, MockModuleIdDependencyTemplate,
    ModulePathNameDependencyTemplate, RstestDynamicImportOriginDependencyTemplate,
    RstestESMImportSideEffectDependencyTemplate, RstestESMImportSpecifierDependencyTemplate,
    RstestRequireResolveOriginDependencyTemplate, RstestUrlDependencyTemplate,
  },
  mock_hoist::hoist_chunk_assets,
  mock_resolver::{is_synthetic_mock_dep, resolve_mock_request},
  options::{ResolvedRstestConfig, RstestPluginOptions},
  parser::RstestParserPlugin,
};

#[plugin]
#[derive(Debug)]
pub struct RstestPlugin {
  options: RstestPluginOptions,
  /// Resolved once in `apply()` and shared across hooks and parser plugins.
  resolved_config: OnceLock<Arc<ResolvedRstestConfig>>,
}

impl RstestPlugin {
  pub fn new(options: RstestPluginOptions) -> Self {
    Self::new_inner(options, OnceLock::new())
  }
}

#[plugin_hook(NormalModuleFactoryBeforeResolve for RstestPlugin)]
async fn nmf_before_resolve(&self, data: &mut ModuleFactoryCreateData) -> Result<Option<bool>> {
  if is_synthetic_mock_dep(data)
    && let Some(result) = resolve_mock_request(&self.options.manual_mock_root, data).await
  {
    return Ok(Some(result));
  }

  Ok(None)
}

#[plugin_hook(NormalModuleFactoryParser for RstestPlugin)]
async fn nmf_parser(
  &self,
  module_type: &ModuleType,
  parser: &mut Box<dyn ParserAndGenerator>,
  parser_options: Option<&ParserOptions>,
) -> Result<()> {
  if module_type.is_js_like()
    && let Some(parser) = parser.downcast_mut::<JavaScriptParserAndGenerator>()
    && let Some(config) = self.resolved_config.get()
  {
    let javascript_options = parser_options.and_then(|options| options.get_javascript());
    let import_meta_resolve_disabled =
      javascript_options.is_some_and(|options| options.import_meta_resolve == Some(true));
    let commonjs_magic_comments = javascript_options
      .and_then(|options| options.commonjs_magic_comments)
      .unwrap_or(false);

    parser.add_parser_plugin(Box::new(RstestParserPlugin::new(
      Arc::clone(config),
      import_meta_resolve_disabled,
      commonjs_magic_comments,
    )) as BoxJavascriptParserPlugin);
  }

  Ok(())
}

#[plugin_hook(CompilerCompilation for RstestPlugin)]
async fn compilation(
  &self,
  compilation: &mut Compilation,
  _params: &mut CompilationParams,
) -> Result<()> {
  compilation.set_dependency_template(
    ModulePathNameDependencyTemplate::template_type(),
    Arc::new(ModulePathNameDependencyTemplate::default()),
  );

  compilation.set_dependency_template(
    MockMethodDependencyTemplate::template_type(),
    Arc::new(MockMethodDependencyTemplate::default()),
  );

  compilation.set_dependency_template(
    MockModuleIdDependencyTemplate::template_type(),
    Arc::new(MockModuleIdDependencyTemplate::default()),
  );

  if let Some(config) = self.resolved_config.get() {
    if config.update_import_mock_api
      || config.update_require_mock_api
      || config.dynamic_import_origin_callee.is_some()
    {
      let callee = config
        .dynamic_import_origin_callee
        .as_deref()
        .map(str::to_string);
      compilation.set_dependency_template(
        RstestDynamicImportOriginDependencyTemplate::template_type(),
        Arc::new(RstestDynamicImportOriginDependencyTemplate::new(callee)),
      );
    }

    if let Some(callee) = config.require_resolve_origin_callee.as_deref() {
      compilation.set_dependency_template(
        RstestRequireResolveOriginDependencyTemplate::template_type(),
        Arc::new(RstestRequireResolveOriginDependencyTemplate::new(
          callee.to_string(),
        )),
      );
    }
  }

  Ok(())
}

#[plugin_hook(CompilerCompilation for RstestPlugin, stage = 9999)]
async fn compilation_stage_9999(
  &self,
  compilation: &mut Compilation,
  _params: &mut CompilationParams,
) -> Result<()> {
  // Override ESM import template for importActual hoist ordering.
  compilation.set_dependency_template(
    RstestESMImportSideEffectDependencyTemplate::template_type(),
    Arc::new(RstestESMImportSideEffectDependencyTemplate::default()),
  );
  compilation.set_dependency_template(
    RstestESMImportSpecifierDependencyTemplate::template_type(),
    Arc::new(RstestESMImportSpecifierDependencyTemplate::default()),
  );

  // Override the default import dependency template.
  compilation.set_dependency_template(
    ImportDependencyTemplate::template_type(),
    Arc::new(ImportDependencyTemplate::default()),
  );

  if !self.options.preserve_new_url.is_empty() {
    compilation.set_dependency_template(
      RstestUrlDependencyTemplate::template_type(),
      Arc::new(RstestUrlDependencyTemplate::new(
        self.options.preserve_new_url.clone(),
      )),
    );
  }

  Ok(())
}

#[plugin_hook(CompilationProcessAssets for RstestPlugin, stage = Compilation::PROCESS_ASSETS_STAGE_ADDITIONAL)]
async fn mock_hoist_process_assets(&self, compilation: &mut Compilation) -> Result<()> {
  hoist_chunk_assets(compilation);
  Ok(())
}

#[plugin_hook(CompilationOptimizeDependencies for RstestPlugin, stage = -1000)]
async fn optimize_dependencies(
  &self,
  _compilation: &Compilation,
  _side_effects_optimize_artifact: &mut SideEffectsOptimizeArtifact,
  build_module_graph_artifact: &mut BuildModuleGraphArtifact,
  _exports_info_artifact: &mut ExportsInfoArtifact,
  _diagnostics: &mut Vec<Diagnostic>,
) -> Result<Option<bool>> {
  let mocked_module_ids: IdentifierSet = {
    let module_graph = build_module_graph_artifact.get_module_graph();
    module_graph
      .dependencies()
      .filter(|(_, dep)| dep.dependency_type() == &DependencyType::RstestMockModuleId)
      .filter_map(|(dep_id, _)| {
        module_graph
          .module_identifier_by_dependency_id(&dep_id)
          .copied()
      })
      .collect()
  };

  let module_graph = build_module_graph_artifact.get_module_graph();
  for module_id in mocked_module_ids {
    if let Some(module) = module_graph.module_by_identifier(&module_id)
      && module_declared_side_effect_free(module.as_ref()) == Some(true)
    {
      module.set_factory_meta(FactoryMeta {
        side_effect_free: Some(false),
      });
    }
  }

  Ok(None)
}

impl Plugin for RstestPlugin {
  fn name(&self) -> &'static str {
    "rstest"
  }

  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    let _ = self
      .resolved_config
      .set(Arc::new(ResolvedRstestConfig::resolve(
        &self.options,
        ctx.compiler_options,
      )));

    ctx.compiler_hooks.compilation.tap(compilation::new(self));

    ctx
      .normal_module_factory_hooks
      .before_resolve
      .tap(nmf_before_resolve::new(self));

    ctx
      .compiler_hooks
      .compilation
      .tap(compilation_stage_9999::new(self));

    if self.options.module_path_name
      || self.options.import_meta_path_name
      || self.options.inject_import_meta_rstest_origin
      || self.options.inject_dynamic_import_origin.is_some()
      || self.options.inject_require_resolve_origin.is_some()
      || self.options.inject_import_meta_resolve_origin.is_some()
    {
      ctx
        .normal_module_factory_hooks
        .parser
        .tap(nmf_parser::new(self));
    }

    ctx
      .compilation_hooks
      .optimize_dependencies
      .tap(optimize_dependencies::new(self));

    if self.options.hoist_mock_module {
      ctx
        .compilation_hooks
        .process_assets
        .tap(mock_hoist_process_assets::new(self));
    }

    Ok(())
  }
}
