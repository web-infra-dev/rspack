use rspack_core::{
  Compilation, RuntimeGlobals, RuntimeModule, RuntimeModuleGenerateContext, RuntimeTemplate,
  impl_runtime_module, runtime_module_template,
};

#[impl_runtime_module]
#[derive(Debug)]
pub struct BaseUriRuntimeModule {}

impl BaseUriRuntimeModule {
  pub fn new(runtime_template: &RuntimeTemplate) -> Self {
    Self::with_default(runtime_template)
  }
}

#[async_trait::async_trait]
impl RuntimeModule for BaseUriRuntimeModule {
  fn runtime_module_variables() -> &'static [&'static str] {
    &[]
  }

  fn runtime_requirements(
    &self,
    _compilation: &Compilation,
  ) -> rspack_core::RuntimeModuleRuntimeRequirements {
    rspack_core::RuntimeModuleRuntimeRequirements {
      define: { RuntimeGlobals::BASE_URI },
      ..Default::default()
    }
  }

  runtime_module_template!("runtime/base_uri.ejs");

  async fn generate(
    &self,
    context: &RuntimeModuleGenerateContext<'_>,
  ) -> rspack_error::Result<String> {
    let compilation = context.compilation;
    let base_uri_literal = self
      .chunk()
      .and_then(|ukey| {
        compilation
          .build_chunk_graph_artifact
          .chunk_graph
          .chunks
          .get(&ukey)
      })
      .and_then(|chunk| {
        chunk.get_entry_options(&compilation.build_chunk_graph_artifact.chunk_group_by_ukey)
      })
      .and_then(|options| options.base_uri.as_deref())
      .map(rspack_util::json_stringify_str);
    context.runtime_template.render(
      self.id(),
      Some(serde_json::json!({ "_base_uri_literal": base_uri_literal })),
    )
  }
}
