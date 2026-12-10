use rspack_core::{
  Chunk, Compilation, RuntimeCodeTemplate, RuntimeGlobals, RuntimeModule,
  RuntimeModuleGenerateContext, RuntimeModuleRuntimeRequirements, RuntimeModuleStage,
  RuntimeTemplate, compile_boolean_matcher, impl_runtime_module, runtime_module_template,
};
use rspack_plugin_javascript::impl_plugin_for_js_plugin::chunk_has_js;

use super::utils::{
  get_initial_chunk_ids, get_output_dir, javascript_hmr_runtime_data, stringify_chunks,
};
use crate::{define_runtime_module_templates, get_chunk_runtime_requirements};

define_runtime_module_templates! {
  entry: "runtime/import_scripts_chunk_loading_entry.ejs",
  fragments: {
    install: "runtime/import_scripts_chunk_loading.ejs",
    with_loading: "runtime/import_scripts_chunk_loading_with_loading.ejs",
    with_hmr: "runtime/import_scripts_chunk_loading_with_hmr.ejs",
    with_hmr_manifest: "runtime/import_scripts_chunk_loading_with_hmr_manifest.ejs",
    hmr_runtime: "runtime/javascript_hot_module_replacement.ejs",
  },
  extra_variables: ["importScriptsInstalledChunks", "__rspack_hmr_s_importScripts"],
}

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
    TEMPLATES.install.requirements().dependencies
  }

  pub fn get_runtime_requirements_with_loading() -> RuntimeGlobals {
    TEMPLATES.with_loading.requirements().dependencies
  }

  pub fn get_runtime_requirements_with_hmr() -> RuntimeGlobals {
    TEMPLATES.with_hmr.requirements().dependencies
      | TEMPLATES.hmr_runtime.requirements().dependencies
      | RuntimeGlobals::HMR_RUNTIME_STATE_PREFIX
  }

  pub fn get_runtime_requirements_with_hmr_manifest() -> RuntimeGlobals {
    TEMPLATES.with_hmr_manifest.requirements().dependencies
  }
}

#[async_trait::async_trait]
impl RuntimeModule for ImportScriptsChunkLoadingRuntimeModule {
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
      weak.insert(TEMPLATES.hmr_runtime.requirements().weak);
    }
    if runtime_requirements.contains(RuntimeGlobals::HMR_DOWNLOAD_MANIFEST) {
      dependencies.insert(Self::get_runtime_requirements_with_hmr_manifest());
      define.insert(RuntimeGlobals::HMR_DOWNLOAD_MANIFEST);
    }
    if self.with_create_script_url {
      weak.insert(TEMPLATES.with_loading.requirements().weak);
      if runtime_requirements.contains(RuntimeGlobals::HMR_DOWNLOAD_UPDATE_HANDLERS) {
        weak.insert(TEMPLATES.with_hmr.requirements().weak);
      }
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
      .chunk_graph
      .chunks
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
