use rspack_core::{
  Compilation, Filename, PathData, RuntimeGlobals, RuntimeModule, RuntimeModuleGenerateContext,
  RuntimeTemplate, SourceType, impl_runtime_module,
};
use rspack_util::concat_string;

#[impl_runtime_module]
#[derive(Debug)]
pub struct GetMainFilenameRuntimeModule {
  global: RuntimeGlobals,
  filename: Filename,
}

impl GetMainFilenameRuntimeModule {
  pub fn new(
    runtime_template: &RuntimeTemplate,
    content_type: &'static str,
    global: RuntimeGlobals,
    filename: Filename,
  ) -> Self {
    Self::with_name(
      runtime_template,
      &concat_string!("get_main_filename/", content_type),
      global,
      filename,
    )
  }
}

#[async_trait::async_trait]
impl RuntimeModule for GetMainFilenameRuntimeModule {
  fn runtime_module_variables() -> &'static [&'static str] {
    &[]
  }

  fn runtime_requirements(
    &self,
    compilation: &Compilation,
  ) -> rspack_core::RuntimeModuleRuntimeRequirements {
    rspack_core::RuntimeModuleRuntimeRequirements {
      dependencies: {
        if compilation
          .options
          .output
          .hot_update_main_filename
          .has_hash_placeholder()
        {
          RuntimeGlobals::GET_FULL_HASH
        } else {
          RuntimeGlobals::default()
        }
      },
      define: { self.global },
      ..Default::default()
    }
  }

  async fn generate(
    &self,
    context: &RuntimeModuleGenerateContext<'_>,
  ) -> rspack_error::Result<String> {
    let compilation = context.compilation;
    let runtime_template = context.runtime_template;
    if let Some(chunk_ukey) = self.chunk() {
      let chunk = compilation
        .build_chunk_graph_artifact
        .chunk_by_ukey
        .expect_get(&chunk_ukey);
      let filename = compilation
        .get_path(
          &self.filename,
          PathData::default()
            .chunk(chunk.ukey(), compilation)
            .chunk_id_optional(chunk.id().map(|id| id.as_str()))
            .chunk_hash_optional(chunk.rendered_hash(
              &compilation.chunk_hashes_artifact,
              compilation.options.output.hash_digest_length,
            ))
            .chunk_name_optional(chunk.name_for_filename_template())
            .content_hash_optional(chunk.rendered_content_hash_by_source_type(
              &compilation.chunk_hashes_artifact,
              &SourceType::JavaScript,
              compilation.options.output.hash_digest_length,
            ))
            .hash(
              concat_string!(
                "\" + ",
                runtime_template.render_runtime_globals(&RuntimeGlobals::GET_FULL_HASH),
                "() + \""
              )
              .as_str(),
            )
            .runtime(chunk.runtime().as_str(&compilation.runtime_names)),
        )
        .await?;

      Ok(concat_string!(
        runtime_template.render_runtime_global_definition(&self.global),
        " = function () {\n            return \"",
        filename,
        "\";\n         };\n        "
      ))
    } else {
      unreachable!("should attach chunk for get_main_filename")
    }
  }
}
