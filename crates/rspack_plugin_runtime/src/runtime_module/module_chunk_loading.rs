use std::sync::LazyLock;

use rspack_core::{
  BooleanMatcher, Chunk, ChunkGroupOrderKey, Compilation, RuntimeCodeTemplate, RuntimeGlobals,
  RuntimeModule, RuntimeModuleGenerateContext, RuntimeModuleRuntimeRequirements,
  RuntimeModuleStage, RuntimeTemplate, RuntimeVariable, compile_boolean_matcher,
  impl_runtime_module, runtime_module_template,
};
use rspack_plugin_javascript::impl_plugin_for_js_plugin::chunk_has_js;

use super::utils::{
  get_initial_chunk_ids, get_output_dir, javascript_hmr_runtime_data, stringify_chunks,
};
use crate::{
  LinkPrefetchData, LinkPreloadData, RuntimePlugin, extract_runtime_globals_from_ejs,
  extract_runtime_module_variables_from_ejs, get_chunk_runtime_requirements,
};

static MODULE_CHUNK_LOADING_TEMPLATE: &str = include_str!("runtime/module_chunk_loading.ejs");
static MODULE_CHUNK_LOADING_WITH_LOADING_TEMPLATE: &str =
  include_str!("runtime/module_chunk_loading_with_loading.ejs");
static MODULE_CHUNK_LOADING_WITH_PREFETCH_TEMPLATE: &str =
  include_str!("runtime/module_chunk_loading_with_prefetch.ejs");
static MODULE_CHUNK_LOADING_WITH_PREFETCH_LINK_TEMPLATE: &str =
  include_str!("runtime/module_chunk_loading_with_prefetch_link.ejs");
static MODULE_CHUNK_LOADING_WITH_PRELOAD_TEMPLATE: &str =
  include_str!("runtime/module_chunk_loading_with_preload.ejs");
static MODULE_CHUNK_LOADING_WITH_PRELOAD_LINK_TEMPLATE: &str =
  include_str!("runtime/module_chunk_loading_with_preload_link.ejs");
static MODULE_CHUNK_LOADING_WITH_HMR_TEMPLATE: &str =
  include_str!("runtime/module_chunk_loading_with_hmr.ejs");
static MODULE_CHUNK_LOADING_WITH_HMR_MANIFEST_TEMPLATE: &str =
  include_str!("runtime/module_chunk_loading_with_hmr_manifest.ejs");
static JAVASCRIPT_HOT_MODULE_REPLACEMENT_TEMPLATE: &str =
  include_str!("runtime/javascript_hot_module_replacement.ejs");
static RUNTIME_MODULE_VARIABLES: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
  let mut variables = extract_runtime_module_variables_from_ejs(&[
    MODULE_CHUNK_LOADING_TEMPLATE,
    MODULE_CHUNK_LOADING_WITH_LOADING_TEMPLATE,
    MODULE_CHUNK_LOADING_WITH_PREFETCH_TEMPLATE,
    MODULE_CHUNK_LOADING_WITH_PREFETCH_LINK_TEMPLATE,
    MODULE_CHUNK_LOADING_WITH_PRELOAD_TEMPLATE,
    MODULE_CHUNK_LOADING_WITH_PRELOAD_LINK_TEMPLATE,
    MODULE_CHUNK_LOADING_WITH_HMR_TEMPLATE,
    MODULE_CHUNK_LOADING_WITH_HMR_MANIFEST_TEMPLATE,
    JAVASCRIPT_HOT_MODULE_REPLACEMENT_TEMPLATE,
  ]);
  variables.push("moduleInstalledChunks");
  variables.push("__rspack_hmr_s_module");
  variables
});

static MODULE_CHUNK_LOADING_BASIC_RUNTIME_REQUIREMENTS: LazyLock<RuntimeModuleRuntimeRequirements> =
  LazyLock::new(|| extract_runtime_globals_from_ejs(MODULE_CHUNK_LOADING_TEMPLATE));
static MODULE_CHUNK_LOADING_WITH_LOADING_RUNTIME_REQUIREMENTS: LazyLock<
  RuntimeModuleRuntimeRequirements,
> = LazyLock::new(|| extract_runtime_globals_from_ejs(MODULE_CHUNK_LOADING_WITH_LOADING_TEMPLATE));
static MODULE_CHUNK_LOADING_WITH_PREFETCH_RUNTIME_REQUIREMENTS: LazyLock<
  RuntimeModuleRuntimeRequirements,
> = LazyLock::new(|| {
  extract_runtime_globals_from_ejs(MODULE_CHUNK_LOADING_WITH_PREFETCH_TEMPLATE)
    | extract_runtime_globals_from_ejs(MODULE_CHUNK_LOADING_WITH_PREFETCH_LINK_TEMPLATE)
});
static MODULE_CHUNK_LOADING_WITH_PRELOAD_RUNTIME_REQUIREMENTS: LazyLock<
  RuntimeModuleRuntimeRequirements,
> = LazyLock::new(|| {
  extract_runtime_globals_from_ejs(MODULE_CHUNK_LOADING_WITH_PRELOAD_TEMPLATE)
    | extract_runtime_globals_from_ejs(MODULE_CHUNK_LOADING_WITH_PRELOAD_LINK_TEMPLATE)
});
static MODULE_CHUNK_LOADING_WITH_HMR_RUNTIME_REQUIREMENTS: LazyLock<
  RuntimeModuleRuntimeRequirements,
> = LazyLock::new(|| extract_runtime_globals_from_ejs(MODULE_CHUNK_LOADING_WITH_HMR_TEMPLATE));
static MODULE_CHUNK_LOADING_WITH_HMR_MANIFEST_RUNTIME_REQUIREMENTS: LazyLock<
  RuntimeModuleRuntimeRequirements,
> = LazyLock::new(|| {
  extract_runtime_globals_from_ejs(MODULE_CHUNK_LOADING_WITH_HMR_MANIFEST_TEMPLATE)
});
static JAVASCRIPT_HOT_MODULE_REPLACEMENT_RUNTIME_REQUIREMENTS: LazyLock<
  RuntimeModuleRuntimeRequirements,
> = LazyLock::new(|| extract_runtime_globals_from_ejs(JAVASCRIPT_HOT_MODULE_REPLACEMENT_TEMPLATE));

#[impl_runtime_module]
#[derive(Debug)]
pub struct ModuleChunkLoadingRuntimeModule {
  omit_on_demand_loading: bool,
}

impl ModuleChunkLoadingRuntimeModule {
  pub fn new(runtime_template: &RuntimeTemplate) -> Self {
    Self::with_default(runtime_template, false)
  }

  pub fn without_on_demand_loading(runtime_template: &RuntimeTemplate) -> Self {
    Self::with_default(runtime_template, true)
  }

  pub fn get_runtime_requirements_basic() -> RuntimeGlobals {
    MODULE_CHUNK_LOADING_BASIC_RUNTIME_REQUIREMENTS.dependencies
  }
  pub fn get_runtime_requirements_with_loading() -> RuntimeGlobals {
    MODULE_CHUNK_LOADING_WITH_LOADING_RUNTIME_REQUIREMENTS.dependencies
  }
  pub fn get_runtime_requirements_with_prefetch() -> RuntimeGlobals {
    MODULE_CHUNK_LOADING_WITH_PREFETCH_RUNTIME_REQUIREMENTS.dependencies
  }
  pub fn get_runtime_requirements_with_preload() -> RuntimeGlobals {
    MODULE_CHUNK_LOADING_WITH_PRELOAD_RUNTIME_REQUIREMENTS.dependencies
  }
  pub fn get_runtime_requirements_with_hmr() -> RuntimeGlobals {
    MODULE_CHUNK_LOADING_WITH_HMR_RUNTIME_REQUIREMENTS.dependencies
      | JAVASCRIPT_HOT_MODULE_REPLACEMENT_RUNTIME_REQUIREMENTS.dependencies
      | RuntimeGlobals::HMR_RUNTIME_STATE_PREFIX
  }
  pub fn get_runtime_requirements_with_hmr_manifest() -> RuntimeGlobals {
    MODULE_CHUNK_LOADING_WITH_HMR_MANIFEST_RUNTIME_REQUIREMENTS.dependencies
  }
}

impl ModuleChunkLoadingRuntimeModule {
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
            "new URL({}, {}.url);",
            rspack_util::json_stringify_str(root_output_dir),
            compilation.options.output.import_meta_name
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
}

#[async_trait::async_trait]
impl RuntimeModule for ModuleChunkLoadingRuntimeModule {
  fn runtime_module_variables() -> &'static [&'static str] {
    RUNTIME_MODULE_VARIABLES.as_slice()
  }

  fn runtime_requirements(&self, compilation: &Compilation) -> RuntimeModuleRuntimeRequirements {
    let Some(chunk_ukey) = self.chunk() else {
      return RuntimeModuleRuntimeRequirements::default();
    };
    let runtime_requirements = get_chunk_runtime_requirements(compilation, &chunk_ukey);
    let mut dependencies = Self::get_runtime_requirements_basic();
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
      define.insert(RuntimeGlobals::EXTERNAL_INSTALL_CHUNK);
    }
    if runtime_requirements.contains(RuntimeGlobals::HMR_DOWNLOAD_UPDATE_HANDLERS) {
      dependencies.insert(Self::get_runtime_requirements_with_hmr() | RuntimeGlobals::MODULE_CACHE);
      weak.insert(JAVASCRIPT_HOT_MODULE_REPLACEMENT_RUNTIME_REQUIREMENTS.weak);
    }
    if runtime_requirements.contains(RuntimeGlobals::HMR_DOWNLOAD_MANIFEST) {
      dependencies.insert(Self::get_runtime_requirements_with_hmr_manifest());
      define.insert(RuntimeGlobals::HMR_DOWNLOAD_MANIFEST);
    }
    if runtime_requirements.contains(RuntimeGlobals::PREFETCH_CHUNK_HANDLERS) {
      let requirements = *MODULE_CHUNK_LOADING_WITH_PREFETCH_RUNTIME_REQUIREMENTS;
      dependencies.insert(requirements.dependencies);
      weak.insert(requirements.weak);
    }
    if runtime_requirements.contains(RuntimeGlobals::PRELOAD_CHUNK_HANDLERS) {
      let requirements = *MODULE_CHUNK_LOADING_WITH_PRELOAD_RUNTIME_REQUIREMENTS;
      dependencies.insert(requirements.dependencies);
      weak.insert(requirements.weak);
    }
    RuntimeModuleRuntimeRequirements {
      dependencies,
      weak,
      define,
      force_context,
    }
  }

  runtime_module_template!(
    source = include_str!("runtime/module_chunk_loading_entry.ejs"),
    fragments = {
      "install" => MODULE_CHUNK_LOADING_TEMPLATE,
      "with_loading" => MODULE_CHUNK_LOADING_WITH_LOADING_TEMPLATE,
      "with_prefetch" => MODULE_CHUNK_LOADING_WITH_PREFETCH_TEMPLATE,
      "with_prefetch_link" => MODULE_CHUNK_LOADING_WITH_PREFETCH_LINK_TEMPLATE,
      "with_preload" => MODULE_CHUNK_LOADING_WITH_PRELOAD_TEMPLATE,
      "with_preload_link" => MODULE_CHUNK_LOADING_WITH_PRELOAD_LINK_TEMPLATE,
      "with_hmr" => MODULE_CHUNK_LOADING_WITH_HMR_TEMPLATE,
      "with_hmr_manifest" => MODULE_CHUNK_LOADING_WITH_HMR_MANIFEST_TEMPLATE,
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

    let hooks = RuntimePlugin::get_compilation_hooks(compilation.id());

    let with_base_uri = runtime_requirements.contains(RuntimeGlobals::BASE_URI);
    let with_external_install_chunk =
      runtime_requirements.contains(RuntimeGlobals::EXTERNAL_INSTALL_CHUNK);
    let with_loading = runtime_requirements.contains(RuntimeGlobals::ENSURE_CHUNK_HANDLERS)
      && !self.omit_on_demand_loading;
    let with_on_chunk_load = runtime_requirements.contains(RuntimeGlobals::ON_CHUNKS_LOADED);
    let with_hmr = runtime_requirements.contains(RuntimeGlobals::HMR_DOWNLOAD_UPDATE_HANDLERS);
    let with_hmr_manifest = runtime_requirements.contains(RuntimeGlobals::HMR_DOWNLOAD_MANIFEST);

    let is_neutral_platform = compilation.platform.is_neutral();

    let with_prefetch = runtime_requirements.contains(RuntimeGlobals::PREFETCH_CHUNK_HANDLERS)
      && (compilation.options.output.environment.supports_document() || is_neutral_platform)
      && chunk.has_child_by_order(
        compilation,
        &ChunkGroupOrderKey::Prefetch,
        true,
        &chunk_has_js,
      );
    let with_preload = runtime_requirements.contains(RuntimeGlobals::PRELOAD_CHUNK_HANDLERS)
      && (compilation.options.output.environment.supports_document() || is_neutral_platform)
      && chunk.has_child_by_order(
        compilation,
        &ChunkGroupOrderKey::Preload,
        true,
        &chunk_has_js,
      );

    let condition_map = compilation
      .build_chunk_graph_artifact
      .chunk_graph
      .get_chunk_condition_map(&chunk.ukey(), compilation, chunk_has_js);
    let has_js_matcher = compile_boolean_matcher(&condition_map);
    let initial_chunks = get_initial_chunk_ids(self.chunk(), compilation, chunk_has_js);

    let root_output_dir = get_output_dir(chunk, compilation, true).await?;
    let import_function_name = &compilation.options.output.import_function_name;

    let has_js = !matches!(has_js_matcher, BooleanMatcher::Condition(false));

    let mut source = if with_base_uri {
      self.generate_base_uri(chunk, compilation, &root_output_dir, runtime_template)
    } else {
      "// no BaseURI".to_string()
    };

    let cross_origin_loading = &compilation.options.output.cross_origin_loading;
    let link_prefetch = if with_prefetch && has_js {
      let code = runtime_template.render(
        &format!("{}_with_prefetch_link", self.id()),
        Some(serde_json::json!({
          "_cross_origin": cross_origin_loading.to_string(),
        })),
      )?;
      Some(
        hooks
          .borrow()
          .link_prefetch
          .call(compilation, LinkPrefetchData { code, chunk })
          .await?
          .code,
      )
    } else {
      None
    };

    let link_preload = if with_preload && has_js {
      let code = runtime_template.render(
        &format!("{}_with_preload_link", self.id()),
        Some(serde_json::json!({
          "_cross_origin": cross_origin_loading.to_string(),
        })),
      )?;
      Some(
        hooks
          .borrow()
          .link_preload
          .call(compilation, LinkPreloadData { code, chunk })
          .await?
          .code,
      )
    } else {
      None
    };

    source.push_str(&runtime_template.render(
      self.id().as_str(),
      Some(serde_json::json!({
        "_template_prefix": self.id().as_str(),
        "_initial_chunks": stringify_chunks(&initial_chunks, 0),
        "_with_loading": with_loading,
        "_has_js": has_js,
        "_js_matcher": has_js_matcher.render("chunkId"),
        "_match_fallback": if matches!(has_js_matcher, BooleanMatcher::Condition(true)) {
          ""
        } else {
          "else moduleInstalledChunks[chunkId] = 0;\n"
        },
        "_with_prefetch": link_prefetch.is_some(),
        "_link_prefetch": link_prefetch,
        "_with_preload": link_preload.is_some(),
        "_link_preload": link_preload,
        "_is_neutral_platform": is_neutral_platform,
        "_with_external_install_chunk": with_external_install_chunk,
        "_with_on_chunk_load": with_on_chunk_load,
        "_with_hmr": with_hmr,
        "_hmr": with_hmr.then(|| javascript_hmr_runtime_data("module", runtime_template)),
        "_with_hmr_manifest": with_hmr_manifest,
        "_modules": runtime_template.render_runtime_variable(&RuntimeVariable::Modules),
        "_import_function_name": import_function_name,
        "_output_dir": root_output_dir,
      })),
    )?);

    Ok(source)
  }

  fn stage(&self) -> RuntimeModuleStage {
    RuntimeModuleStage::Attach
  }
}
