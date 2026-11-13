use rspack_core::{
  BooleanMatcher, Chunk, Compilation, RuntimeCodeTemplate, RuntimeGlobals, RuntimeModule,
  RuntimeModuleGenerateContext, RuntimeModuleRuntimeRequirements, RuntimeModuleStage,
  RuntimeTemplate, compile_boolean_matcher, impl_runtime_module, runtime_module_template,
};
use rspack_plugin_javascript::impl_plugin_for_js_plugin::chunk_has_js;

use super::utils::{
  generate_chunk_cache_controls, generate_node_chunk_loader, get_initial_chunk_ids, get_output_dir,
  javascript_hmr_runtime_data, stringify_chunks,
};
use crate::{define_runtime_module_templates, get_chunk_runtime_requirements};

define_runtime_module_templates! {
  entry: "runtime/require_chunk_loading_entry.ejs",
  fragments: {
    install: "runtime/require_chunk_loading.ejs",
    with_loading: "runtime/require_chunk_loading_with_loading.ejs",
    with_loading_matcher: "runtime/require_chunk_loading_with_loading_matcher.ejs",
    with_on_chunk_load: "runtime/require_chunk_loading_with_on_chunk_load.ejs",
    with_external_install_chunk: "runtime/require_chunk_loading_with_external_install_chunk.ejs",
    with_hmr: "runtime/require_chunk_loading_with_hmr.ejs",
    with_hmr_manifest: "runtime/require_chunk_loading_with_hmr_manifest.ejs",
    hmr_runtime: "runtime/javascript_hot_module_replacement.ejs",
  },
  extra_variables: ["requireInstalledChunks", "__rspack_hmr_s_require"],
}

#[impl_runtime_module]
#[derive(Debug)]
pub struct RequireChunkLoadingRuntimeModule {}

impl RequireChunkLoadingRuntimeModule {
  pub fn new(runtime_template: &RuntimeTemplate) -> Self {
    Self::with_default(runtime_template)
  }
  fn generate_require_cache_clear(
    &self,
    runtime_template: &RuntimeCodeTemplate,
    root_output_dir: &str,
  ) -> String {
    let runtime_scope = runtime_template.render_runtime_globals(&RuntimeGlobals::REQUIRE_SCOPE);
    let get_chunk_script_filename =
      runtime_template.render_runtime_globals(&RuntimeGlobals::GET_CHUNK_SCRIPT_FILENAME);
    let root_output_dir = rspack_util::json_stringify_str(root_output_dir);
    format!(
      r#"
if (typeof require === "function" && {runtime_scope}.chunkCacheControls && {runtime_scope}.chunkCacheControls.require) {{
  var requireChunkCacheControl = {runtime_scope}.chunkCacheControls.require;
  if (!requireChunkCacheControl.__rspack_require_cache_clear_installed__) {{
    var originalRequireChunkClear = requireChunkCacheControl.clear;
    requireChunkCacheControl.__rspack_require_cache_clear_installed__ = true;
    requireChunkCacheControl.clear = function(chunkIds) {{
      for (var i = 0; i < chunkIds.length; i++) {{
        var chunkFile = {root_output_dir} + {get_chunk_script_filename}(chunkIds[i]);
        try {{
          require.cache[require.resolve(chunkFile)] = undefined;
        }} catch (e) {{}}
        try {{
          var path = require("node:path");
          var Module = require("node:module");
          if (Module && Module._cache) Module._cache[path.resolve(__dirname, chunkFile)] = undefined;
        }} catch (e) {{}}
      }}
      return originalRequireChunkClear(chunkIds);
    }};
  }}
}}
"#
    )
  }

  fn generate_base_uri(
    &self,
    chunk: &Chunk,
    compilation: &Compilation,
    root_output_dir: &str,
    runtime_template: &RuntimeCodeTemplate,
  ) -> String {
    let base_uri = chunk
      .get_entry_options(&compilation.build_chunk_graph_artifact.chunk_group_by_ukey)
      .and_then(|options| options.base_uri.as_ref())
      .map_or_else(
        || {
          format!(
            "require(\"url\").pathToFileURL({})",
            if root_output_dir != "./" {
              format!(
                "__dirname + {}",
                rspack_util::json_stringify_str(&format!("/{root_output_dir}"))
              )
            } else {
              "__filename".to_string()
            }
          )
        },
        |base_uri| rspack_util::json_stringify_str(base_uri),
      );
    format!(
      "{} = {};\n",
      runtime_template.render_runtime_globals(&RuntimeGlobals::BASE_URI),
      base_uri
    )
  }

  pub fn get_runtime_requirements_basic() -> RuntimeGlobals {
    TEMPLATES.install.requirements().dependencies
  }

  pub fn get_runtime_requirements_with_loading() -> RuntimeGlobals {
    TEMPLATES.with_loading.requirements().dependencies
      | TEMPLATES.with_loading_matcher.requirements().dependencies
  }

  pub fn get_runtime_requirements_with_on_chunk_load() -> RuntimeGlobals {
    TEMPLATES.with_on_chunk_load.requirements().dependencies
  }

  pub fn get_runtime_requirements_with_hmr() -> RuntimeGlobals {
    TEMPLATES.with_hmr.requirements().dependencies
      | TEMPLATES.hmr_runtime.requirements().dependencies
      | RuntimeGlobals::HMR_RUNTIME_STATE_PREFIX
  }

  pub fn get_runtime_requirements_with_hmr_manifest() -> RuntimeGlobals {
    TEMPLATES.with_hmr_manifest.requirements().dependencies
  }

  pub fn get_runtime_requirements_with_external_install_chunk() -> RuntimeGlobals {
    TEMPLATES
      .with_external_install_chunk
      .requirements()
      .dependencies
  }
}

#[allow(clippy::enum_variant_names)]
#[async_trait::async_trait]
impl RuntimeModule for RequireChunkLoadingRuntimeModule {
  fn runtime_requirements(&self, compilation: &Compilation) -> RuntimeModuleRuntimeRequirements {
    let Some(chunk_ukey) = self.chunk() else {
      return RuntimeModuleRuntimeRequirements::default();
    };
    let runtime_requirements = get_chunk_runtime_requirements(compilation, &chunk_ukey);
    let mut dependencies = Self::get_runtime_requirements_basic()
      | RuntimeGlobals::REQUIRE_SCOPE
      | RuntimeGlobals::MODULE_CACHE;
    let mut weak = RuntimeGlobals::default();
    let mut define = RuntimeGlobals::default();
    let mut force_context = RuntimeGlobals::default();
    if runtime_requirements.contains(RuntimeGlobals::BASE_URI) {
      force_context.insert(RuntimeGlobals::BASE_URI);
    }
    if runtime_requirements.contains(RuntimeGlobals::ENSURE_CHUNK_HANDLERS) {
      dependencies.insert(Self::get_runtime_requirements_with_loading());
    }
    if runtime_requirements.contains(RuntimeGlobals::EXTERNAL_INSTALL_CHUNK) {
      dependencies.insert(Self::get_runtime_requirements_with_external_install_chunk());
      define.insert(RuntimeGlobals::EXTERNAL_INSTALL_CHUNK);
    }
    if runtime_requirements.contains(RuntimeGlobals::ON_CHUNKS_LOADED) {
      dependencies.insert(Self::get_runtime_requirements_with_on_chunk_load());
    }
    if runtime_requirements.contains(RuntimeGlobals::HMR_DOWNLOAD_UPDATE_HANDLERS) {
      dependencies.insert(Self::get_runtime_requirements_with_hmr());
      weak.insert(TEMPLATES.hmr_runtime.requirements().weak);
    }
    if runtime_requirements.contains(RuntimeGlobals::HMR_DOWNLOAD_MANIFEST) {
      dependencies.insert(Self::get_runtime_requirements_with_hmr_manifest());
      define.insert(RuntimeGlobals::HMR_DOWNLOAD_MANIFEST);
    }
    RuntimeModuleRuntimeRequirements {
      dependencies,
      weak,
      define,
      force_context,
    }
  }

  runtime_module_template!(templates = TEMPLATES);

  async fn generate(
    &self,
    context: &RuntimeModuleGenerateContext<'_>,
  ) -> rspack_error::Result<String> {
    let compilation = context.compilation;
    let runtime_template = context.runtime_template;
    let chunk = compilation
      .build_chunk_graph_artifact
      .chunk_by_ukey
      .expect_get(&self.chunk().expect("The chunk should be attached."));
    let runtime_requirements = get_chunk_runtime_requirements(compilation, &chunk.ukey());

    let with_base_uri = runtime_requirements.contains(RuntimeGlobals::BASE_URI);
    let with_external_install_chunk =
      runtime_requirements.contains(RuntimeGlobals::EXTERNAL_INSTALL_CHUNK);
    let with_on_chunk_load = runtime_requirements.contains(RuntimeGlobals::ON_CHUNKS_LOADED);
    let with_loading = runtime_requirements.contains(RuntimeGlobals::ENSURE_CHUNK_HANDLERS);
    let with_hmr = runtime_requirements.contains(RuntimeGlobals::HMR_DOWNLOAD_UPDATE_HANDLERS);
    let with_hmr_manifest = runtime_requirements.contains(RuntimeGlobals::HMR_DOWNLOAD_MANIFEST);

    let condition_map = compilation
      .build_chunk_graph_artifact
      .chunk_graph
      .get_chunk_condition_map(&chunk.ukey(), compilation, chunk_has_js);
    let has_js_matcher = compile_boolean_matcher(&condition_map);
    let initial_chunks = get_initial_chunk_ids(self.chunk(), compilation, chunk_has_js);
    let root_output_dir = get_output_dir(chunk, compilation, true).await?;

    let mut source = if with_base_uri {
      self.generate_base_uri(chunk, compilation, &root_output_dir, runtime_template)
    } else {
      String::new()
    };
    source.push_str(&generate_node_chunk_loader(runtime_template));
    source.push_str(&generate_chunk_cache_controls(
      runtime_template,
      "require",
      "requireInstalledChunks",
      1,
    ));
    if with_loading {
      source.push_str(&self.generate_require_cache_clear(runtime_template, &root_output_dir));
    }

    source.push_str(&runtime_template.render(
      self.id().as_str(),
      Some(serde_json::json!({
        "_template_prefix": self.id().as_str(),
        "_initial_chunks": stringify_chunks(&initial_chunks, 1),
        "_with_on_chunk_load": with_on_chunk_load,
        "_with_on_chunk_loaded": if with_on_chunk_load {
          format!(
            "{}();",
            runtime_template.render_runtime_globals(&RuntimeGlobals::ON_CHUNKS_LOADED)
          )
        } else {
          String::new()
        },
        "_with_loading": with_loading,
        "_has_js": !matches!(has_js_matcher, BooleanMatcher::Condition(false)),
        "_js_matcher": has_js_matcher.render("chunkId"),
        "_with_external_install_chunk": with_external_install_chunk,
        "_with_hmr": with_hmr,
        "_hmr": with_hmr.then(|| javascript_hmr_runtime_data("require", runtime_template)),
        "_with_hmr_manifest": with_hmr_manifest,
        "_output_dir": root_output_dir,
      })),
    )?);

    Ok(source)
  }

  fn stage(&self) -> RuntimeModuleStage {
    RuntimeModuleStage::Attach
  }
}
