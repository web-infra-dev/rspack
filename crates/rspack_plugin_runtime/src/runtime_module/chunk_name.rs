use rspack_core::{
  Compilation, RuntimeGlobals, RuntimeModule, RuntimeModuleGenerateContext, RuntimeTemplate,
  impl_runtime_module, runtime_module_template,
};

#[impl_runtime_module]
#[derive(Debug)]
pub struct ChunkNameRuntimeModule {}

impl ChunkNameRuntimeModule {
  pub fn new(runtime_template: &RuntimeTemplate) -> Self {
    Self::with_default(runtime_template)
  }
}

#[async_trait::async_trait]
impl RuntimeModule for ChunkNameRuntimeModule {
  fn runtime_module_variables() -> &'static [&'static str] {
    &[]
  }

  fn runtime_requirements(
    &self,
    _compilation: &Compilation,
  ) -> rspack_core::RuntimeModuleRuntimeRequirements {
    rspack_core::RuntimeModuleRuntimeRequirements {
      define: { RuntimeGlobals::CHUNK_NAME },
      ..Default::default()
    }
  }

  runtime_module_template!("runtime/chunk_name.ejs");

  async fn generate(
    &self,
    context: &RuntimeModuleGenerateContext<'_>,
  ) -> rspack_error::Result<String> {
    let chunk_ukey = self.chunk().expect("should attach chunk for chunk_name");
    let chunk = context
      .compilation
      .build_chunk_graph_artifact
      .chunk_graph
      .chunks
      .expect_get(&chunk_ukey);
    context.runtime_template.render(
      self.id(),
      Some(serde_json::json!({ "_chunk_name": chunk.name() })),
    )
  }
}
