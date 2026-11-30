use std::{borrow::Cow, sync::LazyLock};

use rspack_core::{
  BooleanMatcher, Chunk, ChunkGroupOrderKey, Compilation, RuntimeCodeTemplate, RuntimeGlobals,
  RuntimeModule, RuntimeModuleGenerateContext, RuntimeModuleRuntimeRequirements,
  RuntimeModuleStage, RuntimeTemplate, compile_boolean_matcher, impl_runtime_module,
  runtime_module_template,
};
use rspack_plugin_javascript::impl_plugin_for_js_plugin::chunk_has_js;

use super::utils::{get_initial_chunk_ids, javascript_hmr_runtime_data, stringify_chunks};
use crate::{
  LinkPrefetchData, LinkPreloadData, RuntimePlugin, extract_runtime_globals_from_ejs,
  extract_runtime_module_variables_from_ejs, get_chunk_runtime_requirements,
};

static JSONP_CHUNK_LOADING_TEMPLATE: &str = include_str!("runtime/jsonp_chunk_loading.ejs");
static JSONP_CHUNK_LOADING_WITH_PREFETCH_TEMPLATE: &str =
  include_str!("runtime/jsonp_chunk_loading_with_prefetch.ejs");
static JSONP_CHUNK_LOADING_WITH_PREFETCH_LINK_TEMPLATE: &str =
  include_str!("runtime/jsonp_chunk_loading_with_prefetch_link.ejs");
static JSONP_CHUNK_LOADING_WITH_PRELOAD_TEMPLATE: &str =
  include_str!("runtime/jsonp_chunk_loading_with_preload.ejs");
static JSONP_CHUNK_LOADING_WITH_PRELOAD_LINK_TEMPLATE: &str =
  include_str!("runtime/jsonp_chunk_loading_with_preload_link.ejs");
static JSONP_CHUNK_LOADING_WITH_HMR_TEMPLATE: &str =
  include_str!("runtime/jsonp_chunk_loading_with_hmr.ejs");
static JSONP_CHUNK_LOADING_WITH_HMR_MANIFEST_TEMPLATE: &str =
  include_str!("runtime/jsonp_chunk_loading_with_hmr_manifest.ejs");
static JSONP_CHUNK_LOADING_WITH_ON_CHUNK_LOAD_TEMPLATE: &str =
  include_str!("runtime/jsonp_chunk_loading_with_on_chunk_load.ejs");
static JSONP_CHUNK_LOADING_WITH_CALLBACK_TEMPLATE: &str =
  include_str!("runtime/jsonp_chunk_loading_with_callback.ejs");
static JAVASCRIPT_HOT_MODULE_REPLACEMENT_TEMPLATE: &str =
  include_str!("runtime/javascript_hot_module_replacement.ejs");
static RUNTIME_MODULE_VARIABLES: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
  let mut variables = extract_runtime_module_variables_from_ejs(&[
    JSONP_CHUNK_LOADING_TEMPLATE,
    JSONP_CHUNK_LOADING_WITH_PREFETCH_TEMPLATE,
    JSONP_CHUNK_LOADING_WITH_PREFETCH_LINK_TEMPLATE,
    JSONP_CHUNK_LOADING_WITH_PRELOAD_TEMPLATE,
    JSONP_CHUNK_LOADING_WITH_PRELOAD_LINK_TEMPLATE,
    JSONP_CHUNK_LOADING_WITH_HMR_TEMPLATE,
    JSONP_CHUNK_LOADING_WITH_HMR_MANIFEST_TEMPLATE,
    JSONP_CHUNK_LOADING_WITH_ON_CHUNK_LOAD_TEMPLATE,
    JSONP_CHUNK_LOADING_WITH_CALLBACK_TEMPLATE,
    JAVASCRIPT_HOT_MODULE_REPLACEMENT_TEMPLATE,
  ]);
  variables.push("jsonpInstalledChunks");
  variables.push("__rspack_hmr_s_jsonp");
  variables
});

static JSONP_CHUNK_LOADING_BASIC_RUNTIME_REQUIREMENTS: LazyLock<RuntimeModuleRuntimeRequirements> =
  LazyLock::new(|| extract_runtime_globals_from_ejs(JSONP_CHUNK_LOADING_TEMPLATE));
static JSONP_CHUNK_LOADING_WITH_PREFETCH_RUNTIME_REQUIREMENTS: LazyLock<
  RuntimeModuleRuntimeRequirements,
> = LazyLock::new(|| {
  extract_runtime_globals_from_ejs(JSONP_CHUNK_LOADING_WITH_PREFETCH_TEMPLATE)
    | extract_runtime_globals_from_ejs(JSONP_CHUNK_LOADING_WITH_PREFETCH_LINK_TEMPLATE)
});
static JSONP_CHUNK_LOADING_WITH_PRELOAD_RUNTIME_REQUIREMENTS: LazyLock<
  RuntimeModuleRuntimeRequirements,
> = LazyLock::new(|| {
  extract_runtime_globals_from_ejs(JSONP_CHUNK_LOADING_WITH_PRELOAD_TEMPLATE)
    | extract_runtime_globals_from_ejs(JSONP_CHUNK_LOADING_WITH_PRELOAD_LINK_TEMPLATE)
});
static JSONP_CHUNK_LOADING_WITH_HMR_RUNTIME_REQUIREMENTS: LazyLock<
  RuntimeModuleRuntimeRequirements,
> = LazyLock::new(|| extract_runtime_globals_from_ejs(JSONP_CHUNK_LOADING_WITH_HMR_TEMPLATE));
static JSONP_CHUNK_LOADING_WITH_HMR_MANIFEST_RUNTIME_REQUIREMENTS: LazyLock<
  RuntimeModuleRuntimeRequirements,
> = LazyLock::new(|| {
  extract_runtime_globals_from_ejs(JSONP_CHUNK_LOADING_WITH_HMR_MANIFEST_TEMPLATE)
});
static JSONP_CHUNK_LOADING_WITH_ON_CHUNK_LOAD_RUNTIME_REQUIREMENTS: LazyLock<
  RuntimeModuleRuntimeRequirements,
> = LazyLock::new(|| {
  extract_runtime_globals_from_ejs(JSONP_CHUNK_LOADING_WITH_ON_CHUNK_LOAD_TEMPLATE)
});
static JSONP_CHUNK_LOADING_WITH_CALLBACK_RUNTIME_REQUIREMENTS: LazyLock<
  RuntimeModuleRuntimeRequirements,
> = LazyLock::new(|| extract_runtime_globals_from_ejs(JSONP_CHUNK_LOADING_WITH_CALLBACK_TEMPLATE));
static JAVASCRIPT_HOT_MODULE_REPLACEMENT_RUNTIME_REQUIREMENTS: LazyLock<
  RuntimeModuleRuntimeRequirements,
> = LazyLock::new(|| extract_runtime_globals_from_ejs(JAVASCRIPT_HOT_MODULE_REPLACEMENT_TEMPLATE));

#[impl_runtime_module]
#[derive(Debug)]
pub struct JsonpChunkLoadingRuntimeModule {}

impl JsonpChunkLoadingRuntimeModule {
  pub fn new(runtime_template: &RuntimeTemplate) -> Self {
    Self::with_default(runtime_template)
  }

  pub fn get_runtime_requirements_basic() -> RuntimeGlobals {
    JSONP_CHUNK_LOADING_BASIC_RUNTIME_REQUIREMENTS.dependencies
  }
  pub fn get_runtime_requirements_with_prefetch() -> RuntimeGlobals {
    JSONP_CHUNK_LOADING_WITH_PREFETCH_RUNTIME_REQUIREMENTS.dependencies
  }
  pub fn get_runtime_requirements_with_preload() -> RuntimeGlobals {
    JSONP_CHUNK_LOADING_WITH_PRELOAD_RUNTIME_REQUIREMENTS.dependencies
  }
  pub fn get_runtime_requirements_with_hmr() -> RuntimeGlobals {
    JSONP_CHUNK_LOADING_WITH_HMR_RUNTIME_REQUIREMENTS.dependencies
      | JAVASCRIPT_HOT_MODULE_REPLACEMENT_RUNTIME_REQUIREMENTS.dependencies
      | RuntimeGlobals::HMR_RUNTIME_STATE_PREFIX
  }
  pub fn get_runtime_requirements_with_hmr_manifest() -> RuntimeGlobals {
    JSONP_CHUNK_LOADING_WITH_HMR_MANIFEST_RUNTIME_REQUIREMENTS.dependencies
  }
  pub fn get_runtime_requirements_with_on_chunk_load() -> RuntimeGlobals {
    JSONP_CHUNK_LOADING_WITH_ON_CHUNK_LOAD_RUNTIME_REQUIREMENTS.dependencies
  }
  pub fn get_runtime_requirements_with_callback() -> RuntimeGlobals {
    JSONP_CHUNK_LOADING_WITH_CALLBACK_RUNTIME_REQUIREMENTS.dependencies
  }
}

impl JsonpChunkLoadingRuntimeModule {
  fn generate_base_uri(
    &self,
    chunk: &Chunk,
    compilation: &Compilation,
    runtime_template: &RuntimeCodeTemplate,
  ) -> String {
    let base_uri = chunk
      .get_entry_options(&compilation.build_chunk_graph_artifact.chunk_group_by_ukey)
      .and_then(|options| options.base_uri.as_ref())
      .map_or(
        Cow::Borrowed("document.baseURI || self.location.href"),
        |base_uri| Cow::Owned(rspack_util::json_stringify_str(base_uri)),
      );
    format!(
      "{} = {};\n",
      runtime_template.render_runtime_globals(&RuntimeGlobals::BASE_URI),
      base_uri
    )
  }
}

#[allow(clippy::enum_variant_names)]
#[async_trait::async_trait]
impl RuntimeModule for JsonpChunkLoadingRuntimeModule {
  fn runtime_module_variables() -> &'static [&'static str] {
    RUNTIME_MODULE_VARIABLES.as_slice()
  }

  fn runtime_requirements(&self, compilation: &Compilation) -> RuntimeModuleRuntimeRequirements {
    let Some(chunk_ukey) = self.chunk() else {
      return RuntimeModuleRuntimeRequirements::default();
    };
    let runtime_requirements = get_chunk_runtime_requirements(compilation, &chunk_ukey);
    let mut dependencies = Self::get_runtime_requirements_basic()
      | RuntimeGlobals::MODULE_FACTORIES
      | RuntimeGlobals::REQUIRE_SCOPE
      | RuntimeGlobals::MODULE_CACHE;
    let mut weak = RuntimeGlobals::default();
    let mut define = RuntimeGlobals::default();
    let mut force_context = RuntimeGlobals::default();
    if runtime_requirements.contains(RuntimeGlobals::BASE_URI) {
      force_context.insert(RuntimeGlobals::BASE_URI);
    }
    if runtime_requirements.contains(RuntimeGlobals::ON_CHUNKS_LOADED) {
      dependencies.insert(Self::get_runtime_requirements_with_on_chunk_load());
    }
    if runtime_requirements.contains(RuntimeGlobals::HMR_DOWNLOAD_UPDATE_HANDLERS) {
      dependencies.insert(
        Self::get_runtime_requirements_with_hmr()
          | RuntimeGlobals::MODULE_CACHE
          | RuntimeGlobals::ENSURE_CHUNK_HANDLERS
          | RuntimeGlobals::HMR_RUNTIME_STATE_PREFIX,
      );
      weak.insert(JAVASCRIPT_HOT_MODULE_REPLACEMENT_RUNTIME_REQUIREMENTS.weak);
    }
    if runtime_requirements.contains(RuntimeGlobals::HMR_DOWNLOAD_MANIFEST) {
      dependencies.insert(Self::get_runtime_requirements_with_hmr_manifest());
      define.insert(RuntimeGlobals::HMR_DOWNLOAD_MANIFEST);
    }
    if runtime_requirements.contains(RuntimeGlobals::PREFETCH_CHUNK_HANDLERS) {
      let requirements = *JSONP_CHUNK_LOADING_WITH_PREFETCH_RUNTIME_REQUIREMENTS;
      dependencies.insert(requirements.dependencies);
      weak.insert(requirements.weak);
    }
    if runtime_requirements.contains(RuntimeGlobals::PRELOAD_CHUNK_HANDLERS) {
      let requirements = *JSONP_CHUNK_LOADING_WITH_PRELOAD_RUNTIME_REQUIREMENTS;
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
    source = include_str!("runtime/jsonp_chunk_loading_entry.ejs"),
    fragments = {
      "with_loading" => JSONP_CHUNK_LOADING_TEMPLATE,
      "with_prefetch" => JSONP_CHUNK_LOADING_WITH_PREFETCH_TEMPLATE,
      "with_prefetch_link" => JSONP_CHUNK_LOADING_WITH_PREFETCH_LINK_TEMPLATE,
      "with_preload" => JSONP_CHUNK_LOADING_WITH_PRELOAD_TEMPLATE,
      "with_preload_link" => JSONP_CHUNK_LOADING_WITH_PRELOAD_LINK_TEMPLATE,
      "with_hmr" => JSONP_CHUNK_LOADING_WITH_HMR_TEMPLATE,
      "with_hmr_manifest" => JSONP_CHUNK_LOADING_WITH_HMR_MANIFEST_TEMPLATE,
      "with_on_chunk_load" => JSONP_CHUNK_LOADING_WITH_ON_CHUNK_LOAD_TEMPLATE,
      "with_callback" => JSONP_CHUNK_LOADING_WITH_CALLBACK_TEMPLATE,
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
      .expect_get(&self.chunk().expect("The chunk should be attached"));

    let runtime_requirements = get_chunk_runtime_requirements(compilation, &chunk.ukey());
    let with_base_uri = runtime_requirements.contains(RuntimeGlobals::BASE_URI);
    let with_loading = runtime_requirements.contains(RuntimeGlobals::ENSURE_CHUNK_HANDLERS);
    let with_on_chunk_load = runtime_requirements.contains(RuntimeGlobals::ON_CHUNKS_LOADED);
    let with_hmr = runtime_requirements.contains(RuntimeGlobals::HMR_DOWNLOAD_UPDATE_HANDLERS);
    let with_hmr_manifest = runtime_requirements.contains(RuntimeGlobals::HMR_DOWNLOAD_MANIFEST);
    let with_callback = runtime_requirements.contains(RuntimeGlobals::CHUNK_CALLBACK);
    let with_prefetch = runtime_requirements.contains(RuntimeGlobals::PREFETCH_CHUNK_HANDLERS)
      && compilation.options.output.environment.supports_document()
      && chunk.has_child_by_order(
        compilation,
        &ChunkGroupOrderKey::Prefetch,
        true,
        &chunk_has_js,
      );
    let with_preload = runtime_requirements.contains(RuntimeGlobals::PRELOAD_CHUNK_HANDLERS)
      && compilation.options.output.environment.supports_document()
      && chunk.has_child_by_order(
        compilation,
        &ChunkGroupOrderKey::Preload,
        true,
        &chunk_has_js,
      );
    let with_fetch_priority = runtime_requirements.contains(RuntimeGlobals::HAS_FETCH_PRIORITY);
    let cross_origin_loading = &compilation.options.output.cross_origin_loading;
    let script_type = &compilation.options.output.script_type;

    let hooks = RuntimePlugin::get_compilation_hooks(compilation.id());

    let condition_map = compilation
      .build_chunk_graph_artifact
      .chunk_graph
      .get_chunk_condition_map(&chunk.ukey(), compilation, chunk_has_js);
    let has_js_matcher = compile_boolean_matcher(&condition_map);
    let initial_chunks = get_initial_chunk_ids(self.chunk(), compilation, chunk_has_js);

    let js_matcher = has_js_matcher.render("chunkId");
    let has_js = !matches!(has_js_matcher, BooleanMatcher::Condition(false));

    let mut source = if with_base_uri {
      self.generate_base_uri(chunk, compilation, runtime_template)
    } else {
      String::new()
    };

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
          "_script_type": script_type.as_str(),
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

    let output = &compilation.options.output;
    let global_object = &output.global_object;
    let chunk_loading_global = &output.chunk_loading_global;

    source.push_str(&runtime_template.render(
      self.id().as_str(),
      Some(serde_json::json!({
        "_template_prefix": self.id().as_str(),
        "_initial_chunks": stringify_chunks(&initial_chunks, 0),
        "_with_loading": with_loading,
        "_has_js": has_js,
        "_js_matcher": js_matcher,
        "_fetch_priority": if with_fetch_priority { ", fetchPriority" } else { "" },
        "_with_prefetch": link_prefetch.is_some(),
        "_link_prefetch": link_prefetch,
        "_with_preload": link_preload.is_some(),
        "_link_preload": link_preload,
        "_with_hmr": with_hmr,
        "_hmr": with_hmr.then(|| javascript_hmr_runtime_data("jsonp", runtime_template)),
        "_with_hmr_manifest": with_hmr_manifest,
        "_with_on_chunk_load": with_on_chunk_load,
        "_with_callback": with_callback,
        "_chunk_loading_global_expr": format!(r#"{global_object}["{chunk_loading_global}"]"#),
        "_global_object": global_object,
        "_hot_update_global": rspack_util::json_stringify_str(&output.hot_update_global),
      })),
    )?);

    Ok(source)
  }

  fn stage(&self) -> RuntimeModuleStage {
    RuntimeModuleStage::Attach
  }
}
