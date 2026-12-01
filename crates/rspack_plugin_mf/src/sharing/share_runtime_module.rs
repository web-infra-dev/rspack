use std::{collections::BTreeSet, sync::LazyLock};

use itertools::Itertools;
use rspack_cacheable::{cacheable, cacheable_dyn};
use rspack_core::{
  ChunkGraph, CodeGenerationDataItem, Compilation, ModuleId, RuntimeGlobals, RuntimeModule,
  RuntimeModuleGenerateContext, RuntimeModuleRuntimeRequirements, RuntimeTemplate, SourceType,
  impl_runtime_module,
};
use rspack_plugin_runtime::{
  extract_runtime_globals_from_ejs, extract_runtime_module_variables_from_ejs,
};
use rspack_util::{
  fx_hash::{FxLinkedHashMap, FxLinkedHashSet},
  json_stringify_str,
};
use rustc_hash::FxHashMap;

use super::{
  consume_shared_runtime_module::CodeGenerationDataConsumeShared,
  provide_shared_plugin::ProvideVersion,
};
use crate::{
  ConsumeVersion, ShareScope,
  utils::{json_stringify, runtime_require_scope_name, runtime_require_scope_requirement},
};

static INITIALIZE_SHARING_TEMPLATE: &str = include_str!("./initializeSharing.ejs");
static INITIALIZE_SHARING_RUNTIME_REQUIREMENTS: LazyLock<RuntimeModuleRuntimeRequirements> =
  LazyLock::new(|| RuntimeModuleRuntimeRequirements {
    force_context: RuntimeGlobals::INITIALIZE_SHARING | RuntimeGlobals::SHARE_SCOPE_MAP,
    ..extract_runtime_globals_from_ejs(INITIALIZE_SHARING_TEMPLATE)
  });
static RUNTIME_MODULE_VARIABLES: LazyLock<Vec<&'static str>> =
  LazyLock::new(|| extract_runtime_module_variables_from_ejs(&[INITIALIZE_SHARING_TEMPLATE]));

#[impl_runtime_module]
#[derive(Debug)]
pub struct ShareRuntimeModule {
  enhanced: bool,
}

impl ShareRuntimeModule {
  pub fn new(runtime_template: &RuntimeTemplate, enhanced: bool) -> Self {
    Self::with_name(runtime_template, "sharing", enhanced)
  }
}

#[async_trait::async_trait]
impl RuntimeModule for ShareRuntimeModule {
  fn runtime_module_variables() -> &'static [&'static str] {
    RUNTIME_MODULE_VARIABLES.as_slice()
  }

  fn runtime_requirements(
    &self,
    compilation: &Compilation,
  ) -> rspack_core::RuntimeModuleRuntimeRequirements {
    rspack_core::RuntimeModuleRuntimeRequirements {
      dependencies: {
        INITIALIZE_SHARING_RUNTIME_REQUIREMENTS.dependencies
          | runtime_require_scope_requirement(compilation)
      },
      define: INITIALIZE_SHARING_RUNTIME_REQUIREMENTS.define,
      force_context: RuntimeGlobals::INITIALIZE_SHARING | RuntimeGlobals::SHARE_SCOPE_MAP,
      ..Default::default()
    }
  }

  fn template(&self) -> Vec<(String, String)> {
    vec![(
      self.id().to_string(),
      INITIALIZE_SHARING_TEMPLATE.to_string(),
    )]
  }

  async fn generate(
    &self,
    context: &RuntimeModuleGenerateContext<'_>,
  ) -> rspack_error::Result<String> {
    let compilation = context.compilation;
    let runtime_template = context.runtime_template;
    let chunk_ukey = self
      .chunk()
      .expect("should have chunk in <ShareRuntimeModule as RuntimeModule>::generate");
    let chunk = compilation
      .build_chunk_graph_artifact
      .chunk_by_ukey
      .expect_get(&chunk_ukey);
    let module_graph = compilation.get_module_graph();
    let mut init_per_scope: FxHashMap<
      String,
      FxLinkedHashMap<DataInitStage, FxLinkedHashSet<DataInitInfo>>,
    > = FxHashMap::default();
    let mut provider_scopes = BTreeSet::new();
    let mut layered = false;
    for c in
      chunk.get_all_referenced_chunks(&compilation.build_chunk_graph_artifact.chunk_group_by_ukey)
    {
      let chunk = compilation
        .build_chunk_graph_artifact
        .chunk_by_ukey
        .expect_get(&c);
      let mut modules = compilation
        .build_chunk_graph_artifact
        .chunk_graph
        .get_chunk_modules_identifier_by_source_type(&c, SourceType::ShareInit, module_graph);
      modules.sort_unstable();
      for mid in modules {
        let code_gen = compilation
          .code_generation_results
          .get(&mid, Some(chunk.runtime()));
        let Some(data) = code_gen.data().get::<CodeGenerationDataShareInit>() else {
          continue;
        };
        for item in &data.items {
          if let DataInitInfo::ProvideSharedInfo(info) = &item.init {
            layered |= info.layer.is_some();
            provider_scopes.extend(item.share_scope.scopes().iter().cloned());
          }
          for scope in item.share_scope.scopes() {
            let stages = init_per_scope.entry(scope.clone()).or_default();
            let list = stages
              .entry(item.init_stage)
              .or_insert_with(FxLinkedHashSet::default);
            list.insert(item.init.clone());
          }
        }
      }
      if self.enhanced && !layered {
        for mid in compilation
          .build_chunk_graph_artifact
          .chunk_graph
          .get_chunk_modules_identifier_by_source_type(&c, SourceType::ConsumeShared, module_graph)
        {
          if ChunkGraph::get_module_id(&compilation.module_ids_artifact, mid).is_none() {
            continue;
          }
          let code_gen = compilation
            .code_generation_results
            .get(&mid, Some(chunk.runtime()));
          if let Some(data) = code_gen.data().get::<CodeGenerationDataConsumeShared>() {
            layered |= data.layer.is_some();
          }
        }
      }
    }
    // Only emitted layers require declared dispatch. An empty provider list
    // still opts in for a consumer-only build; no property keeps legacy behavior.
    let declared_share_scopes = if self.enhanced && layered {
      format!(", declaredShareScopes: {}", json_stringify(&provider_scopes))
    } else {
      String::new()
    };
    let scope_to_data_init = init_per_scope
      .into_iter()
      .sorted_unstable_by_key(|(scope, _)| scope.clone())
      .map(|(scope, stages)| {
        let stages: Vec<String> = stages
          .into_iter()
          .sorted_unstable_by_key(|(stage, _)| *stage)
          .flat_map(|(_, inits)| inits)
          .map(|info| match info {
            DataInitInfo::ExternalModuleId(Some(id)) => json_stringify(&id),
            DataInitInfo::ProvideSharedInfo(info) => {
              let mut stage = format!(
                "{{ name: {}, version: {}, factory: {}, eager: {}, treeShakingMode: {}",
                json_stringify_str(&info.name),
                json_stringify_str(&info.version.to_string()),
                info.factory,
                if info.eager { "1" } else { "0" },
                json_stringify(&info.tree_shaking_mode),
              );
              if self.enhanced {
                if let Some(layer) = info.layer {
                  stage += ", layer: ";
                  stage += &json_stringify_str(&layer);
                }
                if let Some(singleton) = info.singleton {
                  stage += ", singleton: ";
                  stage += if singleton { "1" } else { "0" };
                }
                if let Some(required_version) = info.required_version {
                  stage += ", requiredVersion: ";
                  stage += &json_stringify_str(&required_version.to_string());
                }
                if let Some(strict_version) = info.strict_version {
                  stage += ", strictVersion: ";
                  stage += if strict_version { "1" } else { "0" };
                }
              }
              stage += " }";
              stage
            }
            _ => String::new(),
          })
          .collect();
        format!("{}: [{}]", json_stringify_str(&scope), stages.join(", "))
      })
      .collect::<Vec<_>>()
      .join(", ");
    let initialize_sharing_impl = if self.enhanced {
      format!(
        "{initialize_sharing_define} = {initialize_sharing} || function() {{ throw new Error(\"should have {initialize_sharing}\") }}",
        initialize_sharing_define =
          runtime_template.render_runtime_global_definition(&RuntimeGlobals::INITIALIZE_SHARING),
        initialize_sharing =
          runtime_template.render_runtime_globals(&RuntimeGlobals::INITIALIZE_SHARING)
      )
    } else {
      runtime_template.render(self.id().as_str(), None)?
    };
    Ok(format!(
      r#"
{share_scope_map} = {{}};
{require_name}.initializeSharingData = {{ scopeToSharingDataMapping: {{ {scope_to_data_init} }}, uniqueName: {unique_name}{declared_share_scopes} }};
{initialize_sharing_impl}
"#,
      require_name = runtime_require_scope_name(runtime_template),
      share_scope_map = runtime_template.render_runtime_globals(&RuntimeGlobals::SHARE_SCOPE_MAP),
      scope_to_data_init = scope_to_data_init,
      unique_name = json_stringify_str(&compilation.options.output.unique_name),
      initialize_sharing_impl = initialize_sharing_impl,
    ))
  }
}

#[cacheable]
#[derive(Debug, Clone)]
pub struct CodeGenerationDataShareInit {
  pub items: Vec<ShareInitData>,
}

#[cacheable]
#[derive(Debug, Clone)]
pub struct ShareInitData {
  pub share_scope: ShareScope,
  pub init_stage: DataInitStage,
  pub init: DataInitInfo,
}

pub type DataInitStage = i8;

#[cacheable]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DataInitInfo {
  ExternalModuleId(Option<ModuleId>),
  ProvideSharedInfo(ProvideSharedInfo),
}

#[cacheable]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProvideSharedInfo {
  pub name: String,
  pub version: ProvideVersion,
  pub factory: String,
  pub eager: bool,
  pub singleton: Option<bool>,
  pub required_version: Option<ConsumeVersion>,
  pub strict_version: Option<bool>,
  pub layer: Option<String>,
  pub tree_shaking_mode: Option<String>,
}

#[cacheable_dyn]
impl CodeGenerationDataItem for CodeGenerationDataShareInit {}
