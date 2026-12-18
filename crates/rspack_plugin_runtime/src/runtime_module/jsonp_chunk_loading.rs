use std::borrow::Cow;

use rspack_core::{
  BooleanMatcher, Chunk, ChunkGroupOrderKey, Compilation, RuntimeCodeTemplate, RuntimeGlobals,
  RuntimeModule, RuntimeModuleGenerateContext, RuntimeModuleRuntimeRequirements,
  RuntimeModuleStage, RuntimeTemplate, compile_boolean_matcher, impl_runtime_module,
  runtime_module_template,
};
use rspack_plugin_javascript::{
  dependency::is_url_entry_chunk, impl_plugin_for_js_plugin::chunk_has_js,
};

use super::utils::{get_initial_chunk_ids, javascript_hmr_runtime_data, stringify_chunks};
use crate::{
  LinkPrefetchData, LinkPreloadData, RuntimePlugin, define_runtime_module_templates,
  get_chunk_runtime_requirements,
};

define_runtime_module_templates! {
  entry: "runtime/jsonp_chunk_loading_entry.ejs",
  fragments: {
    with_loading: "runtime/jsonp_chunk_loading.ejs",
    with_prefetch: "runtime/jsonp_chunk_loading_with_prefetch.ejs",
    with_prefetch_link: "runtime/jsonp_chunk_loading_with_prefetch_link.ejs",
    with_preload: "runtime/jsonp_chunk_loading_with_preload.ejs",
    with_preload_link: "runtime/jsonp_chunk_loading_with_preload_link.ejs",
    with_hmr: "runtime/jsonp_chunk_loading_with_hmr.ejs",
    with_hmr_manifest: "runtime/jsonp_chunk_loading_with_hmr_manifest.ejs",
    with_on_chunk_load: "runtime/jsonp_chunk_loading_with_on_chunk_load.ejs",
    with_callback: "runtime/jsonp_chunk_loading_with_callback.ejs",
    hmr_runtime: "runtime/javascript_hot_module_replacement.ejs",
  },
  extra_variables: ["jsonpInstalledChunks", "__rspack_hmr_s_jsonp"],
}

#[impl_runtime_module]
#[derive(Debug)]
pub struct JsonpChunkLoadingRuntimeModule {}

impl JsonpChunkLoadingRuntimeModule {
  pub fn new(runtime_template: &RuntimeTemplate) -> Self {
    Self::with_default(runtime_template)
  }

  pub fn get_runtime_requirements_basic() -> RuntimeGlobals {
    TEMPLATES.with_loading.requirements().dependencies
  }
  pub fn get_runtime_requirements_with_prefetch() -> RuntimeGlobals {
    (TEMPLATES.with_prefetch.requirements() | TEMPLATES.with_prefetch_link.requirements())
      .dependencies
  }
  pub fn get_runtime_requirements_with_preload() -> RuntimeGlobals {
    (TEMPLATES.with_preload.requirements() | TEMPLATES.with_preload_link.requirements())
      .dependencies
  }
  pub fn get_runtime_requirements_with_hmr() -> RuntimeGlobals {
    TEMPLATES.with_hmr.requirements().dependencies
      | TEMPLATES.hmr_runtime.requirements().dependencies
      | RuntimeGlobals::HMR_RUNTIME_STATE_PREFIX
  }
  pub fn get_runtime_requirements_with_hmr_manifest() -> RuntimeGlobals {
    TEMPLATES.with_hmr_manifest.requirements().dependencies
  }
  pub fn get_runtime_requirements_with_on_chunk_load() -> RuntimeGlobals {
    TEMPLATES.with_on_chunk_load.requirements().dependencies
  }
  pub fn get_runtime_requirements_with_callback() -> RuntimeGlobals {
    TEMPLATES.with_callback.requirements().dependencies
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
      .map_or_else(
        || {
          Cow::Borrowed(if is_url_entry_chunk(compilation, &chunk.ukey()) {
            "typeof document === 'undefined' ? self.location.href : document.baseURI || self.location.href"
          } else {
            "document.baseURI || self.location.href"
          })
        },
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
      weak.insert(TEMPLATES.hmr_runtime.requirements().weak);
    }
    if runtime_requirements.contains(RuntimeGlobals::HMR_DOWNLOAD_MANIFEST) {
      dependencies.insert(Self::get_runtime_requirements_with_hmr_manifest());
      define.insert(RuntimeGlobals::HMR_DOWNLOAD_MANIFEST);
    }
    if runtime_requirements.contains(RuntimeGlobals::PREFETCH_CHUNK_HANDLERS) {
      let requirements =
        TEMPLATES.with_prefetch.requirements() | TEMPLATES.with_prefetch_link.requirements();
      dependencies.insert(requirements.dependencies);
      weak.insert(requirements.weak);
    }
    if runtime_requirements.contains(RuntimeGlobals::PRELOAD_CHUNK_HANDLERS) {
      let requirements =
        TEMPLATES.with_preload.requirements() | TEMPLATES.with_preload_link.requirements();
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
        &TEMPLATES.with_prefetch_link.key(self.id().as_str()),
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
        &TEMPLATES.with_preload_link.key(self.id().as_str()),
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
