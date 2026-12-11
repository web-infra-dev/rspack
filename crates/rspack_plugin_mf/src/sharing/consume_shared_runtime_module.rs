use std::collections::BTreeMap;

use rspack_cacheable::{cacheable, cacheable_dyn};
use rspack_core::{
  Chunk, ChunkGraph, ChunkUkey, CodeGenerationDataItem, Compilation, ModuleIdentifier,
  RuntimeGlobals, RuntimeModule, RuntimeModuleGenerateContext, RuntimeModuleRuntimeRequirements,
  RuntimeModuleStage, RuntimeTemplate, SourceType, impl_runtime_module, runtime_module_template,
};
use rspack_plugin_runtime::define_runtime_module_templates;
use rspack_util::json_stringify_str;
use rustc_hash::FxHashMap;

use super::consume_shared_plugin::ConsumeVersion;
use crate::{
  ShareScope,
  utils::{
    get_sorted_chunk_modules_by_source_type, json_stringify, runtime_require_scope_requirement,
  },
};

define_runtime_module_templates! {
  entry: "./consumes.ejs",
  fragments: {
    common: "./consumesCommon.ejs",
    initial: "./consumesInitial.ejs",
    loading: "./consumesLoading.ejs",
  },
  extra_variables: [],
}

#[impl_runtime_module]
#[derive(Debug)]
pub struct ConsumeSharedRuntimeModule {
  enhanced: bool,
}

impl ConsumeSharedRuntimeModule {
  pub fn new(runtime_template: &RuntimeTemplate, enhanced: bool) -> Self {
    Self::with_name(runtime_template, "consumes_loading", enhanced)
  }
}

#[async_trait::async_trait]
impl RuntimeModule for ConsumeSharedRuntimeModule {
  runtime_module_template!(templates = TEMPLATES);

  fn runtime_requirements(&self, compilation: &Compilation) -> RuntimeModuleRuntimeRequirements {
    let mut requirements = TEMPLATES.entry.requirements()
      | TEMPLATES.common.requirements()
      | TEMPLATES.initial.requirements()
      | TEMPLATES.loading.requirements();
    requirements
      .dependencies
      .insert(runtime_require_scope_requirement(compilation));
    requirements
  }

  fn stage(&self) -> RuntimeModuleStage {
    RuntimeModuleStage::Attach
  }

  async fn generate(
    &self,
    context: &RuntimeModuleGenerateContext<'_>,
  ) -> rspack_error::Result<String> {
    let compilation = context.compilation;
    let runtime_template = context.runtime_template;
    let chunk_ukey = self
      .chunk()
      .expect("should have chunk in <ConsumeSharedRuntimeModule as RuntimeModule>::generate");
    let chunk = compilation
      .build_chunk_graph_artifact
      .chunk_by_ukey
      .expect_get(&chunk_ukey);
    let module_graph = compilation.get_module_graph();
    let mut chunk_to_module_mapping = BTreeMap::default();
    let mut module_id_to_consume_data_mapping = BTreeMap::default();
    let mut initial_consumes = Vec::new();
    let enhanced = self.enhanced;
    let mut add_module = |module: ModuleIdentifier, chunk: &Chunk, ids: &mut Vec<String>| {
      let id = ChunkGraph::get_module_id(&compilation.module_ids_artifact, module)
        .map(|s| s.to_string())
        .expect("should have moduleId at <ConsumeSharedRuntimeModule as RuntimeModule>::generate");
      ids.push(id.clone());
      let code_gen = compilation
        .code_generation_results
        .get(&module, Some(chunk.runtime()));
      if let Some(data) = code_gen.data().get::<CodeGenerationDataConsumeShared>() {
        let share_scope_json = if enhanced {
          json_stringify(&data.share_scope)
        } else {
          json_stringify_str(
            data
              .share_scope
              .scopes()
              .first()
              .map_or("default", |s| s.as_str()),
          )
        };
        let layer_data = if enhanced {
          format!(
            ", layer: {}, resource: {}",
            json_stringify(&data.layer),
            json_stringify(&data.resource)
          )
        } else {
          String::new()
        };
        module_id_to_consume_data_mapping.insert(id, format!(
          "{{ shareScope: {}, shareKey: {}, import: {}, requiredVersion: {}, strictVersion: {}, singleton: {}, eager: {}{}, fallback: {}, treeShakingMode: {} }}",
          share_scope_json,
          json_stringify(&data.share_key),
          json_stringify(&data.import),
          json_stringify_str(
            &data
              .required_version
              .as_ref()
              .map_or_else(|| "*".to_string(), |v| v.to_string())
          ),
          json_stringify(&data.strict_version),
          json_stringify(&data.singleton),
          json_stringify(&data.eager),
          layer_data,
          data.fallback.as_deref().unwrap_or("undefined"),
          json_stringify(&data.tree_shaking_mode),
        ));
      }
    };
    let mut chunk_to_sorted_ids: FxHashMap<ChunkUkey, Vec<String>> = FxHashMap::default();
    // Match enhanced/webpack behavior: include all referenced chunks so async ones are mapped too
    for chunk_ukey in
      chunk.get_all_referenced_chunks(&compilation.build_chunk_graph_artifact.chunk_group_by_ukey)
    {
      let modules = get_sorted_chunk_modules_by_source_type(
        compilation,
        &chunk_ukey,
        SourceType::ConsumeShared,
        module_graph,
      );
      let chunk = compilation
        .build_chunk_graph_artifact
        .chunk_by_ukey
        .expect_get(&chunk_ukey);
      let mut ids = Vec::with_capacity(modules.len());
      for mid in modules {
        add_module(mid, chunk, &mut ids);
      }
      chunk_to_sorted_ids.insert(chunk_ukey, ids.clone());
      if ids.is_empty() {
        continue;
      }
      chunk_to_module_mapping.insert(
        chunk
          .id()
          .map(|id| id.to_string())
          .expect("should have chunkId at <ConsumeSharedRuntimeModule as RuntimeModule>::generate"),
        ids,
      );
    }
    for initial_chunk_ukey in
      chunk.get_all_initial_chunks(&compilation.build_chunk_graph_artifact.chunk_group_by_ukey)
    {
      if let Some(ids) = chunk_to_sorted_ids.get(&initial_chunk_ukey) {
        initial_consumes.extend(ids.iter().cloned());
        continue;
      }
      let modules = get_sorted_chunk_modules_by_source_type(
        compilation,
        &initial_chunk_ukey,
        SourceType::ConsumeShared,
        module_graph,
      );
      let chunk = compilation
        .build_chunk_graph_artifact
        .chunk_by_ukey
        .expect_get(&initial_chunk_ukey);
      for mid in modules {
        add_module(mid, chunk, &mut initial_consumes);
      }
    }
    let module_id_to_consume_data_mapping = if module_id_to_consume_data_mapping.is_empty() {
      "{}".to_string()
    } else {
      format!(
        "{{{}}}",
        module_id_to_consume_data_mapping
          .into_iter()
          .map(|(k, v)| format!("{}: {}", json_stringify_str(&k), v))
          .collect::<Vec<_>>()
          .join(", ")
      )
    };
    let chunk_mapping = if chunk_to_module_mapping.is_empty() {
      "{}".to_string()
    } else {
      json_stringify(&chunk_to_module_mapping)
    };
    let initial_consumes_json = if initial_consumes.is_empty() {
      "[]".to_string()
    } else {
      json_stringify(&initial_consumes)
    };
    let with_loading = ChunkGraph::get_chunk_runtime_requirements(compilation, &chunk_ukey)
      .contains(RuntimeGlobals::ENSURE_CHUNK_HANDLERS);

    // Keep the original line endings of the generated fallback factories.
    runtime_template.render_preserving_line_endings(
      self.id(),
      Some(serde_json::json!({
        "_template_prefix": self.id().as_str(),
        "_chunk_mapping": chunk_mapping,
        "_module_id_to_consume_data_mapping": module_id_to_consume_data_mapping,
        "_initial_consumes": initial_consumes_json,
        "_enhanced": enhanced,
        "_with_initial": !initial_consumes.is_empty(),
        "_with_loading": with_loading,
      })),
    )
  }
}

#[cacheable]
#[derive(Debug, Clone)]
pub struct CodeGenerationDataConsumeShared {
  pub share_scope: ShareScope,
  pub share_key: String,
  pub import: Option<String>,
  pub resource: Option<String>,
  pub required_version: Option<ConsumeVersion>,
  pub strict_version: bool,
  pub singleton: bool,
  pub eager: bool,
  pub layer: Option<String>,
  pub fallback: Option<String>,
  pub tree_shaking_mode: Option<String>,
}

#[cacheable_dyn]
impl CodeGenerationDataItem for CodeGenerationDataConsumeShared {}
