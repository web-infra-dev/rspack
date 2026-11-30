use std::sync::LazyLock;

use rspack_core::{
  Chunk, Compilation, RuntimeCodeTemplate, RuntimeGlobals, RuntimeModule,
  RuntimeModuleGenerateContext, RuntimeModuleRuntimeRequirements, RuntimeModuleStage,
  RuntimeTemplate, compile_boolean_matcher, impl_runtime_module, runtime_module_template,
};
use rspack_plugin_javascript::impl_plugin_for_js_plugin::chunk_has_js;

use super::utils::{
  get_initial_chunk_ids, get_output_dir, javascript_hmr_runtime_data, stringify_chunks,
};
use crate::{
  extract_runtime_globals_from_ejs, extract_runtime_module_variables_from_ejs,
  get_chunk_runtime_requirements,
};

static IMPORT_SCRIPTS_CHUNK_LOADING_TEMPLATE: &str =
  include_str!("runtime/import_scripts_chunk_loading.ejs");
static IMPORT_SCRIPTS_CHUNK_LOADING_WITH_LOADING_TEMPLATE: &str =
  include_str!("runtime/import_scripts_chunk_loading_with_loading.ejs");
static IMPORT_SCRIPTS_CHUNK_LOADING_WITH_HMR_TEMPLATE: &str =
  include_str!("runtime/import_scripts_chunk_loading_with_hmr.ejs");
static IMPORT_SCRIPTS_CHUNK_LOADING_WITH_HMR_MANIFEST_TEMPLATE: &str =
  include_str!("runtime/import_scripts_chunk_loading_with_hmr_manifest.ejs");
static JAVASCRIPT_HOT_MODULE_REPLACEMENT_TEMPLATE: &str =
  include_str!("runtime/javascript_hot_module_replacement.ejs");
static RUNTIME_MODULE_VARIABLES: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
  let mut variables = extract_runtime_module_variables_from_ejs(&[
    IMPORT_SCRIPTS_CHUNK_LOADING_TEMPLATE,
    IMPORT_SCRIPTS_CHUNK_LOADING_WITH_LOADING_TEMPLATE,
    IMPORT_SCRIPTS_CHUNK_LOADING_WITH_HMR_TEMPLATE,
    IMPORT_SCRIPTS_CHUNK_LOADING_WITH_HMR_MANIFEST_TEMPLATE,
    JAVASCRIPT_HOT_MODULE_REPLACEMENT_TEMPLATE,
  ]);
  variables.push("importScriptsInstalledChunks");
  variables.push("__rspack_hmr_s_importScripts");
  variables
});

static IMPORT_SCRIPTS_CHUNK_LOADING_RUNTIME_REQUIREMENTS: LazyLock<
  RuntimeModuleRuntimeRequirements,
> = LazyLock::new(|| extract_runtime_globals_from_ejs(IMPORT_SCRIPTS_CHUNK_LOADING_TEMPLATE));
static IMPORT_SCRIPTS_CHUNK_LOADING_WITH_LOADING_RUNTIME_REQUIREMENTS: LazyLock<
  RuntimeModuleRuntimeRequirements,
> = LazyLock::new(|| {
  extract_runtime_globals_from_ejs(IMPORT_SCRIPTS_CHUNK_LOADING_WITH_LOADING_TEMPLATE)
});
static IMPORT_SCRIPTS_CHUNK_LOADING_WITH_HMR_RUNTIME_REQUIREMENTS: LazyLock<
  RuntimeModuleRuntimeRequirements,
> = LazyLock::new(|| {
  extract_runtime_globals_from_ejs(IMPORT_SCRIPTS_CHUNK_LOADING_WITH_HMR_TEMPLATE)
});
static IMPORT_SCRIPTS_CHUNK_LOADING_WITH_HMR_MANIFEST_RUNTIME_REQUIREMENTS: LazyLock<
  RuntimeModuleRuntimeRequirements,
> = LazyLock::new(|| {
  extract_runtime_globals_from_ejs(IMPORT_SCRIPTS_CHUNK_LOADING_WITH_HMR_MANIFEST_TEMPLATE)
});
static JAVASCRIPT_HOT_MODULE_REPLACEMENT_RUNTIME_REQUIREMENTS: LazyLock<
  RuntimeModuleRuntimeRequirements,
> = LazyLock::new(|| extract_runtime_globals_from_ejs(JAVASCRIPT_HOT_MODULE_REPLACEMENT_TEMPLATE));

#[impl_runtime_module]
#[derive(Debug, Default)]
pub struct ImportScriptsChunkLoadingRuntimeModule {
  with_create_script_url: bool,
}

impl ImportScriptsChunkLoadingRuntimeModule {
  pub fn new(runtime_template: &RuntimeTemplate, with_create_script_url: bool) -> Self {
    Self::with_default(runtime_template, with_create_script_url)
  }

  async fn generate_base_uri(
    &self,
    chunk: &Chunk,
    compilation: &Compilation,
    runtime_template: &RuntimeCodeTemplate,
  ) -> rspack_error::Result<String> {
    let base_uri = if let Some(base_uri) = chunk
      .get_entry_options(&compilation.build_chunk_graph_artifact.chunk_group_by_ukey)
      .and_then(|options| options.base_uri.as_ref())
      .map(|base_uri| rspack_util::json_stringify_str(base_uri))
    {
      base_uri
    } else {
      let root_output_dir = get_output_dir(chunk, compilation, false).await?;
      format!(
        "self.location + {}",
        rspack_util::json_stringify_str(&if root_output_dir.is_empty() {
          String::new()
        } else {
          format!("/../{root_output_dir}")
        })
      )
    };
    Ok(format!(
      "{} = {};\n",
      runtime_template.render_runtime_globals(&RuntimeGlobals::BASE_URI),
      base_uri
    ))
  }

  pub fn get_runtime_requirements_basic() -> RuntimeGlobals {
    IMPORT_SCRIPTS_CHUNK_LOADING_RUNTIME_REQUIREMENTS.dependencies
  }

  pub fn get_runtime_requirements_with_loading() -> RuntimeGlobals {
    IMPORT_SCRIPTS_CHUNK_LOADING_WITH_LOADING_RUNTIME_REQUIREMENTS.dependencies
  }

  pub fn get_runtime_requirements_with_hmr() -> RuntimeGlobals {
    IMPORT_SCRIPTS_CHUNK_LOADING_WITH_HMR_RUNTIME_REQUIREMENTS.dependencies
      | JAVASCRIPT_HOT_MODULE_REPLACEMENT_RUNTIME_REQUIREMENTS.dependencies
      | RuntimeGlobals::HMR_RUNTIME_STATE_PREFIX
  }

  pub fn get_runtime_requirements_with_hmr_manifest() -> RuntimeGlobals {
    IMPORT_SCRIPTS_CHUNK_LOADING_WITH_HMR_MANIFEST_RUNTIME_REQUIREMENTS.dependencies
  }
}

#[async_trait::async_trait]
impl RuntimeModule for ImportScriptsChunkLoadingRuntimeModule {
  fn runtime_module_variables() -> &'static [&'static str] {
    RUNTIME_MODULE_VARIABLES.as_slice()
  }

  fn runtime_requirements(&self, compilation: &Compilation) -> RuntimeModuleRuntimeRequirements {
    let Some(chunk_ukey) = self.chunk() else {
      return RuntimeModuleRuntimeRequirements::default();
    };
    let runtime_requirements = get_chunk_runtime_requirements(compilation, &chunk_ukey);
    let mut dependencies = Self::get_runtime_requirements_basic()
      | Self::get_runtime_requirements_with_loading()
      | RuntimeGlobals::MODULE_CACHE;
    let mut weak = RuntimeGlobals::default();
    let mut define = RuntimeGlobals::default();
    let mut force_context = RuntimeGlobals::default();
    if runtime_requirements.contains(RuntimeGlobals::BASE_URI) {
      force_context.insert(RuntimeGlobals::BASE_URI);
    }
    if runtime_requirements.contains(RuntimeGlobals::HMR_DOWNLOAD_UPDATE_HANDLERS) {
      dependencies.insert(Self::get_runtime_requirements_with_hmr());
      weak.insert(JAVASCRIPT_HOT_MODULE_REPLACEMENT_RUNTIME_REQUIREMENTS.weak);
    }
    if runtime_requirements.contains(RuntimeGlobals::HMR_DOWNLOAD_MANIFEST) {
      dependencies.insert(Self::get_runtime_requirements_with_hmr_manifest());
      define.insert(RuntimeGlobals::HMR_DOWNLOAD_MANIFEST);
    }
    if self.with_create_script_url {
      weak.insert(IMPORT_SCRIPTS_CHUNK_LOADING_WITH_LOADING_RUNTIME_REQUIREMENTS.weak);
      if runtime_requirements.contains(RuntimeGlobals::HMR_DOWNLOAD_UPDATE_HANDLERS) {
        weak.insert(IMPORT_SCRIPTS_CHUNK_LOADING_WITH_HMR_RUNTIME_REQUIREMENTS.weak);
      }
    }
    RuntimeModuleRuntimeRequirements {
      dependencies,
      weak,
      define,
      force_context,
    }
  }

  runtime_module_template!(
    source = include_str!("runtime/import_scripts_chunk_loading_entry.ejs"),
    fragments = {
      "install" => IMPORT_SCRIPTS_CHUNK_LOADING_TEMPLATE,
      "with_loading" => IMPORT_SCRIPTS_CHUNK_LOADING_WITH_LOADING_TEMPLATE,
      "with_hmr" => IMPORT_SCRIPTS_CHUNK_LOADING_WITH_HMR_TEMPLATE,
      "with_hmr_manifest" => IMPORT_SCRIPTS_CHUNK_LOADING_WITH_HMR_MANIFEST_TEMPLATE,
      "hmr_runtime" => JAVASCRIPT_HOT_MODULE_REPLACEMENT_TEMPLATE,
    }
  );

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
    let initial_chunks = get_initial_chunk_ids(self.chunk(), compilation, chunk_has_js);

    let with_base_uri = runtime_requirements.contains(RuntimeGlobals::BASE_URI);
    let with_hmr = runtime_requirements.contains(RuntimeGlobals::HMR_DOWNLOAD_UPDATE_HANDLERS);
    let with_hmr_manifest = runtime_requirements.contains(RuntimeGlobals::HMR_DOWNLOAD_MANIFEST);
    let with_loading = runtime_requirements.contains(RuntimeGlobals::ENSURE_CHUNK_HANDLERS);
    let with_callback = runtime_requirements.contains(RuntimeGlobals::CHUNK_CALLBACK);

    let condition_map = compilation
      .build_chunk_graph_artifact
      .chunk_graph
      .get_chunk_condition_map(&chunk.ukey(), compilation, chunk_has_js);
    let has_js_matcher = compile_boolean_matcher(&condition_map);

    let mut source = if with_base_uri {
      self
        .generate_base_uri(chunk, compilation, runtime_template)
        .await?
    } else {
      String::new()
    };

    let output = &compilation.options.output;
    let global_object = &output.global_object;
    let chunk_loading_global = &output.chunk_loading_global;

    source.push_str(&runtime_template.render(
      self.id().as_str(),
      Some(serde_json::json!({
        "_template_prefix": self.id().as_str(),
        "_initial_chunks": stringify_chunks(&initial_chunks, 1),
        "_with_loading": with_loading,
        "_with_callback": with_callback,
        "_chunk_loading_global_expr": format!(r#"{global_object}["{chunk_loading_global}"]"#),
        "_js_matcher": has_js_matcher.render("chunkId"),
        "_with_create_script_url": self.with_create_script_url,
        "_with_hmr": with_hmr,
        "_hmr": with_hmr.then(|| javascript_hmr_runtime_data("importScripts", runtime_template)),
        "_with_hmr_manifest": with_hmr_manifest,
        "_global_object": global_object.as_str(),
        "_hot_update_global": rspack_util::json_stringify_str(&output.hot_update_global),
      })),
    )?);

    Ok(source)
  }

  fn stage(&self) -> RuntimeModuleStage {
    RuntimeModuleStage::Attach
  }
}
