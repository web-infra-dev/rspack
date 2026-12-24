use cow_utils::CowUtils;
use rspack_collections::IdentifierMap;
use rspack_core::{
  BoxPlugin, ChunkUkey, Compilation, CompilationRuntimeModule, CompilationRuntimeRequirementInTree,
  ModuleIdentifier, Plugin, PluginExt, RuntimeCodeTemplate, RuntimeGlobals, RuntimeModule,
  RuntimeVariable, runtime_variable_name,
};
use rspack_error::Result;
use rspack_hook::{plugin, plugin_hook};

pub fn builtin_plugins() -> Vec<BoxPlugin> {
  vec![RstestRuntimePlugin::new().boxed()]
}

#[plugin]
#[derive(Debug)]
struct RstestRuntimePlugin;

impl RstestRuntimePlugin {
  fn new() -> Self {
    Self::new_inner()
  }

  fn generate_define_property_getters_runtime_source(
    runtime_template: &RuntimeCodeTemplate,
  ) -> String {
    let define_property_getters =
      runtime_template.render_runtime_globals(&RuntimeGlobals::DEFINE_PROPERTY_GETTERS);
    let has_own_property =
      runtime_template.render_runtime_globals(&RuntimeGlobals::HAS_OWN_PROPERTY);

    format!(
      r#"{define_property_getters} = function(exports, getters, values) {{
	var define = function(defs, kind) {{
		if(!defs) return;
		for(var key in defs) {{
			if({has_own_property}(defs, key) && !{has_own_property}(exports, key)) {{
				var descriptor = {{ enumerable: true, configurable: true }};
				descriptor[kind] = defs[key];
				Object.defineProperty(exports, key, descriptor);
			}}
		}}
	}};
	define(getters, "get");
	define(values, "value");
}};"#
    )
  }

  fn add_rstest_mock_chunk_loading_guard(
    source: String,
    runtime_scope: &str,
    legacy_runtime_scope: &str,
    module_factories: &str,
  ) -> String {
    // TODO: Remove this compatibility guard once the minimum supported Rstest version
    // no longer patches the old runtime template on the JavaScript side.
    let rstest_mock_chunk_loading_guard = format!(
      "if (Object.keys({runtime_scope}.rstest_original_modules || {{}}).includes(moduleId) || Object.keys({runtime_scope}.rstest_original_module_factories || {{}}).includes(moduleId)) continue;"
    );
    let legacy_rstest_mock_chunk_loading_guard = format!(
      "if (Object.keys({runtime_scope}.rstest_original_modules).includes(moduleId) || Object.keys({runtime_scope}.rstest_original_module_factories).includes(moduleId)) continue;"
    );
    let webpack_rstest_mock_chunk_loading_guard = format!(
      "if (Object.keys({legacy_runtime_scope}.rstest_original_modules || {{}}).includes(moduleId) || Object.keys({legacy_runtime_scope}.rstest_original_module_factories || {{}}).includes(moduleId)) continue;"
    );
    let legacy_webpack_rstest_mock_chunk_loading_guard = format!(
      "if (Object.keys({legacy_runtime_scope}.rstest_original_modules).includes(moduleId) || Object.keys({legacy_runtime_scope}.rstest_original_module_factories).includes(moduleId)) continue;"
    );

    let source = source
      .cow_replace(
        &webpack_rstest_mock_chunk_loading_guard,
        &rstest_mock_chunk_loading_guard,
      )
      .cow_replace(
        &legacy_webpack_rstest_mock_chunk_loading_guard,
        &rstest_mock_chunk_loading_guard,
      )
      .into_owned();

    if source.contains(&rstest_mock_chunk_loading_guard)
      || source.contains(&legacy_rstest_mock_chunk_loading_guard)
    {
      return source;
    }

    source
      // require_chunk_loading.ejs declares `moduleId` in the loop initializer.
      .cow_replace(
        "for (var moduleId in moreModules) {",
        &format!("for (var moduleId in moreModules) {{\n\t\t{rstest_mock_chunk_loading_guard}"),
      )
      // module_chunk_loading.ejs declares `moduleId` before the loop.
      .cow_replace(
        "for (moduleId in moreModules) {",
        &format!("for (moduleId in moreModules) {{\n\t\t{rstest_mock_chunk_loading_guard}"),
      )
      // Covers runtimeMode: "rspack" and other generated code that iterates
      // the module factories registry directly.
      .cow_replace(
        &format!("for (moduleId in {module_factories}) {{"),
        &format!("for (moduleId in {module_factories}) {{\n\t\t{rstest_mock_chunk_loading_guard}"),
      )
      .into_owned()
  }
}

#[plugin_hook(CompilationRuntimeModule for RstestRuntimePlugin, stage = i32::MAX)]
async fn runtime_module(
  &self,
  compilation: &Compilation,
  module_identifier: &ModuleIdentifier,
  _chunk: &ChunkUkey,
  runtime_modules: &mut IdentifierMap<Box<dyn RuntimeModule>>,
) -> Result<()> {
  let Some(runtime_module) = runtime_modules.get_mut(module_identifier) else {
    return Ok(());
  };

  match runtime_module.get_constructor_name().as_str() {
    "DefinePropertyGettersRuntimeModule" => {
      let runtime_template = compilation
        .runtime_template
        .create_runtime_module_code_template();
      runtime_module.set_custom_source(
        RstestRuntimePlugin::generate_define_property_getters_runtime_source(&runtime_template),
      );
    }
    "RequireChunkLoadingRuntimeModule" | "ModuleChunkLoadingRuntimeModule" => {
      let runtime_template = compilation
        .runtime_template
        .create_runtime_module_code_template();
      let context = rspack_core::RuntimeModuleGenerateContext {
        compilation,
        runtime_template: &runtime_template,
      };
      let source = runtime_module.generate_with_custom(&context).await?;
      let runtime_scope = runtime_template.render_runtime_variable(&RuntimeVariable::Require);
      let legacy_runtime_scope = runtime_variable_name(&RuntimeVariable::Require);
      let module_factories = runtime_template.render_runtime_variable(&RuntimeVariable::Modules);
      runtime_module.set_custom_source(RstestRuntimePlugin::add_rstest_mock_chunk_loading_guard(
        source,
        &runtime_scope,
        legacy_runtime_scope,
        &module_factories,
      ));
    }
    _ => {}
  }

  Ok(())
}

#[plugin_hook(CompilationRuntimeRequirementInTree for RstestRuntimePlugin)]
async fn runtime_requirements_in_tree(
  &self,
  _compilation: &Compilation,
  _chunk_ukey: &ChunkUkey,
  _all_runtime_requirements: &RuntimeGlobals,
  _runtime_requirements: &RuntimeGlobals,
  runtime_requirements_mut: &mut RuntimeGlobals,
  _runtime_modules_to_add: &mut Vec<(ChunkUkey, Box<dyn RuntimeModule>)>,
) -> Result<Option<()>> {
  // Rstest injects mock module factories that call `__webpack_require__.d` at
  // runtime. When every ESM export in a bundle is value-bound, no generated
  // module source references the `.d` runtime global and it can be tree-shaken
  // away, so keep it available unconditionally.
  runtime_requirements_mut.insert(RuntimeGlobals::DEFINE_PROPERTY_GETTERS);
  Ok(None)
}

impl Plugin for RstestRuntimePlugin {
  fn name(&self) -> &'static str {
    "rstest runtime"
  }

  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx
      .compilation_hooks
      .runtime_module
      .tap(runtime_module::new(self));
    ctx
      .compilation_hooks
      .runtime_requirement_in_tree
      .tap(runtime_requirements_in_tree::new(self));

    Ok(())
  }
}
