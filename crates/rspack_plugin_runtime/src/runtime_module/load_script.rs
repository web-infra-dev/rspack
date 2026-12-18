use rspack_core::{
  ChunkUkey, Compilation, RuntimeGlobals, RuntimeModule, RuntimeModuleGenerateContext,
  RuntimeTemplate, impl_runtime_module, runtime_module_template,
};
use rspack_plugin_javascript::dependency::is_url_entry_chunk;

use crate::{
  CreateScriptData, RuntimeModuleChunkWrapper, RuntimePlugin, define_runtime_module_templates,
  get_chunk_runtime_requirements,
};

define_runtime_module_templates! {
  entry: "runtime/load_script.ejs",
  fragments: {
    create_script: "runtime/load_script_create_script.ejs",
  },
  extra_variables: ["uniqueName"],
}

#[impl_runtime_module]
#[derive(Debug)]
pub struct LoadScriptRuntimeModule {
  unique_name: String,
  with_create_script_url: bool,
  chunk_ukey: ChunkUkey,
}

impl LoadScriptRuntimeModule {
  pub fn new(
    runtime_template: &RuntimeTemplate,
    unique_name: String,
    with_create_script_url: bool,
    chunk_ukey: ChunkUkey,
  ) -> Self {
    Self::with_default(
      runtime_template,
      unique_name,
      with_create_script_url,
      chunk_ukey,
    )
  }
}

#[async_trait::async_trait]
impl RuntimeModule for LoadScriptRuntimeModule {
  runtime_module_template!(templates = TEMPLATES);

  fn runtime_requirements(
    &self,
    _compilation: &Compilation,
  ) -> rspack_core::RuntimeModuleRuntimeRequirements {
    let entry_requirements = TEMPLATES.entry.requirements();
    let create_script_requirements = TEMPLATES.create_script.requirements();
    rspack_core::RuntimeModuleRuntimeRequirements {
      dependencies: {
        let mut requirements =
          entry_requirements.dependencies | create_script_requirements.dependencies;
        if self.with_create_script_url {
          requirements.insert(RuntimeGlobals::CREATE_SCRIPT_URL);
        }
        requirements
      },
      weak: entry_requirements.weak | create_script_requirements.weak,
      define: entry_requirements.define,
      ..Default::default()
    }
  }

  async fn generate(
    &self,
    context: &RuntimeModuleGenerateContext<'_>,
  ) -> rspack_error::Result<String> {
    let compilation = context.compilation;
    let runtime_template = context.runtime_template;
    let runtime_requirements = get_chunk_runtime_requirements(compilation, &self.chunk_ukey);
    let with_fetch_priority = runtime_requirements.contains(RuntimeGlobals::HAS_FETCH_PRIORITY);

    let unique_prefix = if self.unique_name.is_empty() {
      None
    } else {
      Some(format!(
        r#"var uniqueName = {};"#,
        rspack_util::json_stringify_str(&format!("{}:", self.unique_name))
      ))
    };

    let create_script_code = runtime_template.render(
      &TEMPLATES.create_script.key(self.id().as_str()),
      Some(serde_json::json!({
        "_script_type": &compilation.options.output.script_type,
        "_unique_prefix": unique_prefix.is_some(),
        "_with_fetch_priority": with_fetch_priority,
        "_with_create_script_url": self.with_create_script_url,
        "_cross_origin": compilation.options.output.cross_origin_loading.to_string(),
        "_chunk_load_timeout": compilation.options.output.chunk_load_timeout.saturating_div(1000).to_string(),
      })),
    )?;

    let hooks = RuntimePlugin::get_compilation_hooks(compilation.id());
    let chunk_ukey = self.chunk_ukey;
    let res = hooks
      .borrow()
      .create_script
      .call(CreateScriptData {
        code: create_script_code,
        chunk: RuntimeModuleChunkWrapper {
          chunk_ukey,
          compilation_id: compilation.id(),
        },
      })
      .await?;

    runtime_template.render(
      self.id(),
      Some(serde_json::json!({
        "_unique_prefix": unique_prefix.unwrap_or_default(),
        "_create_script": res.code,
        "_chunk_load_timeout": compilation.options.output.chunk_load_timeout.to_string(),
        "_fetch_priority": if with_fetch_priority { ", fetchPriority" } else { "" },
        "_with_import_scripts": is_url_entry_chunk(compilation, &self.chunk_ukey),
        "_with_create_script_url": self.with_create_script_url,
      })),
    )
  }
}
