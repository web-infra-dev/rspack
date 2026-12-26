use rspack_core::{
  Compilation, PathData, RuntimeGlobals, RuntimeModule, RuntimeModuleGenerateContext,
  RuntimeTemplate, SourceType, impl_runtime_module, runtime_module_template,
};
use rspack_util::concat_string;

// TODO workaround for get_chunk_update_filename
#[impl_runtime_module]
#[derive(Debug)]
pub struct GetChunkUpdateFilenameRuntimeModule {}

impl GetChunkUpdateFilenameRuntimeModule {
  pub fn new(runtime_template: &RuntimeTemplate) -> Self {
    Self::with_default(runtime_template)
  }
}

#[async_trait::async_trait]
impl RuntimeModule for GetChunkUpdateFilenameRuntimeModule {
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
          .hot_update_chunk_filename
          .has_hash_placeholder()
        {
          RuntimeGlobals::GET_FULL_HASH
        } else {
          RuntimeGlobals::default()
        }
      },
      define: { RuntimeGlobals::GET_CHUNK_UPDATE_SCRIPT_FILENAME },
      ..Default::default()
    }
  }

  runtime_module_template!("runtime/get_chunk_update_filename.ejs");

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
          &compilation.options.output.hot_update_chunk_filename,
          PathData::default()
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
                "' + ",
                runtime_template.render_runtime_globals(&RuntimeGlobals::GET_FULL_HASH),
                "() + '"
              )
              .as_str(),
            )
            .id("' + chunkId + '")
            .runtime(chunk.runtime().as_str(&compilation.runtime_names)),
        )
        .await?;

      let source = runtime_template.render(
        self.id(),
        Some(serde_json::json!({
          "_filename": concat_string!("'", filename, "'"),
        })),
      )?;

      Ok(source)
    } else {
      unreachable!("should attach chunk for get_main_filename")
    }
  }
}
