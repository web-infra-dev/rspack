use rspack_core::{
  Compilation, RuntimeGlobals, RuntimeModule, RuntimeModuleGenerateContext, RuntimeTemplate,
  impl_runtime_module, runtime_module_template,
};

#[impl_runtime_module]
#[derive(Debug)]
pub struct StartupEntrypointRuntimeModule {
  async_chunk_loading: bool,
}

impl StartupEntrypointRuntimeModule {
  pub fn new(runtime_template: &RuntimeTemplate, async_chunk_loading: bool) -> Self {
    Self::with_default(runtime_template, async_chunk_loading)
  }
}

#[async_trait::async_trait]
impl RuntimeModule for StartupEntrypointRuntimeModule {
  fn runtime_module_variables() -> &'static [&'static str] {
    &[]
  }

  // All instances share the first template registered for this ID in a compilation.
  runtime_module_template!(
    self,
    source = format!(
      "<% _async_chunk_loading = {} %>{}",
      u8::from(self.async_chunk_loading),
      include_str!("runtime/startup_entrypoint.ejs")
    )
  );

  async fn generate(
    &self,
    context: &RuntimeModuleGenerateContext<'_>,
  ) -> rspack_error::Result<String> {
    context.runtime_template.render(self.id(), None)
  }
  fn runtime_requirements(
    &self,
    _compilation: &Compilation,
  ) -> rspack_core::RuntimeModuleRuntimeRequirements {
    rspack_core::RuntimeModuleRuntimeRequirements {
      dependencies: RuntimeGlobals::REQUIRE
        | RuntimeGlobals::ENSURE_CHUNK
        | RuntimeGlobals::ENSURE_CHUNK_INCLUDE_ENTRIES,
      define: { RuntimeGlobals::STARTUP_ENTRYPOINT },
      ..Default::default()
    }
  }
}
