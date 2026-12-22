mod container;
mod manifest;
mod sharing;

use std::borrow::Cow;

use rspack_hash::{RspackHash, RspackHasher};

pub(crate) fn push_identifier_component(key: &mut String, value: &str) {
  key.push_str(rspack_util::itoa::Buffer::new().format(value.len()));
  key.push(':');
  key.push_str(value);
}

pub(crate) fn contextify_request<'a>(context: &str, request: &'a str) -> Cow<'a, str> {
  if context.is_empty() {
    return Cow::Borrowed(request);
  }
  if request.contains('!') {
    let contextified = rspack_core::contextify(context, request);
    if contextified == request {
      Cow::Borrowed(request)
    } else {
      Cow::Owned(contextified)
    }
  } else {
    rspack_util::identifier::absolute_to_request(context, request)
  }
}

#[rspack_cacheable::cacheable(hashable)]
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
pub enum ShareScope {
  Single(String),
  Multiple(Vec<String>),
}

impl ShareScope {
  pub fn key(&self) -> String {
    match self {
      ShareScope::Single(scope) => scope.clone(),
      ShareScope::Multiple(scopes) => scopes.join("|"),
    }
  }

  /// Stable, collision-free representation for internal module identifiers.
  /// Runtime and display values must continue to use [`Self::scopes`] or [`Self::key`].
  pub(crate) fn identifier_key(&self) -> String {
    let mut key = String::new();
    match self {
      ShareScope::Single(scope) => {
        key.push('s');
        push_identifier_component(&mut key, scope);
      }
      ShareScope::Multiple(scopes) => {
        key.push('m');
        key.push_str(rspack_util::itoa::Buffer::new().format(scopes.len()));
        key.push(':');
        for scope in scopes {
          push_identifier_component(&mut key, scope);
        }
      }
    }
    key
  }

  pub(crate) fn identifier_fragment(&self) -> String {
    match self {
      ShareScope::Single(scope) => format!("({scope})"),
      ShareScope::Multiple(_) => format!("[{}]", self.identifier_key()),
    }
  }

  pub fn scopes(&self) -> &[String] {
    match self {
      ShareScope::Single(s) => std::slice::from_ref(s),
      ShareScope::Multiple(v) => v.as_slice(),
    }
  }

  pub fn is_empty(&self) -> bool {
    match self {
      ShareScope::Single(_) => false,
      ShareScope::Multiple(v) => v.is_empty(),
    }
  }
}

pub(crate) fn push_shared_identity_key(
  key: &mut String,
  share_scope: &ShareScope,
  share_key: &str,
  layer: Option<&str>,
) {
  push_identifier_component(key, &share_scope.identifier_key());
  match layer {
    Some(layer) => {
      key.push('l');
      push_identifier_component(key, layer);
    }
    None => key.push('n'),
  }
  push_identifier_component(key, share_key);
}

pub(crate) fn shared_identity_key(
  share_scope: &ShareScope,
  share_key: &str,
  layer: Option<&str>,
) -> String {
  let mut key = String::new();
  push_shared_identity_key(&mut key, share_scope, share_key, layer);
  key
}

/// Cloned to key independent provider, consumer, and export-usage maps with the same identity.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct SharedIdentity {
  pub(crate) share_scope: ShareScope,
  pub(crate) share_key: String,
  pub(crate) layer: Option<String>,
}

impl SharedIdentity {
  pub(crate) fn new(share_scope: &ShareScope, share_key: &str, layer: Option<&str>) -> Self {
    Self {
      share_scope: share_scope.clone(),
      share_key: share_key.to_string(),
      layer: layer.map(str::to_string),
    }
  }

  pub(crate) fn identifier_key(&self) -> String {
    shared_identity_key(&self.share_scope, &self.share_key, self.layer.as_deref())
  }
}

impl RspackHash for ShareScope {
  fn hash(&self, state: &mut RspackHasher) {
    match self {
      ShareScope::Single(scope) => scope.hash(state),
      ShareScope::Multiple(scopes) => scopes.hash(state),
    }
  }
}

pub use container::{
  container_plugin::{
    ContainerPlugin, ContainerPluginOptions, EnhancedContainerPluginOptions, EnhancedExposeOptions,
    ExposeOptions,
  },
  container_reference_plugin::{
    ContainerReferencePlugin, ContainerReferencePluginOptions, RemoteOptions,
  },
  embed_federation_runtime_module::EmbedFederationRuntimeModule,
  module_federation_runtime_plugin::{
    BundlerRuntimeExclusion, ModuleFederationRuntimeExperimentsOptions,
    ModuleFederationRuntimePlugin, ModuleFederationRuntimePluginOptions,
  },
};
pub use manifest::{
  EnhancedManifestExposeOption, EnhancedManifestSharedOption,
  EnhancedModuleFederationManifestPluginOptions, ManifestExposeOption, ManifestSharedOption,
  ModuleFederationManifestPlugin, ModuleFederationManifestPluginOptions, RemoteAliasTarget,
  StatsBuildInfo,
};
pub use sharing::{
  collect_shared_entry_plugin::{
    CollectSharedEntryPlugin, CollectSharedEntryPluginOptions,
    EnhancedCollectSharedEntryPluginOptions,
  },
  consume_shared_module::ConsumeSharedModule,
  consume_shared_plugin::{
    ConsumeOptions, ConsumeSharedPlugin, ConsumeSharedPluginOptions, ConsumeVersion,
    EnhancedConsumeOptions, EnhancedConsumeSharedPluginOptions,
  },
  provide_shared_module::ProvideSharedModule,
  provide_shared_plugin::{
    EnhancedProvideOptions, ProvideOptions, ProvideSharedPlugin, ProvideVersion,
  },
  share_runtime_module::{
    CodeGenerationDataShareInit, DataInitStage, ShareInitData, ShareRuntimeModule,
  },
  share_runtime_plugin::ShareRuntimePlugin,
  shared_container_plugin::{
    EnhancedSharedContainerPluginOptions, SharedContainerPlugin, SharedContainerPluginOptions,
  },
  shared_used_exports_optimizer_plugin::{
    EnhancedOptimizeSharedConfig, EnhancedSharedUsedExportsOptimizerPluginOptions,
    OptimizeSharedConfig, SharedUsedExportsOptimizerPlugin,
    SharedUsedExportsOptimizerPluginOptions,
  },
};

mod utils {
  use std::fmt;

  use rspack_core::{
    ChunkUkey, Compilation, DependencyType, ModuleCodeTemplate, ModuleGraph, ModuleIdentifier,
    RuntimeCodeTemplate, RuntimeGlobals, RuntimeGlobalsRenderMode, RuntimeVariable, SourceType,
    runtime_mode::RuntimeMode,
  };
  use serde::Serialize;

  pub fn get_sorted_chunk_modules_by_source_type(
    compilation: &Compilation,
    chunk: &ChunkUkey,
    source_type: SourceType,
    module_graph: &ModuleGraph,
  ) -> Vec<ModuleIdentifier> {
    let mut modules = compilation
      .build_chunk_graph_artifact
      .chunk_graph
      .get_chunk_modules_identifier_by_source_type(chunk, source_type, module_graph);
    let context = compilation.options.context.as_str();
    modules.sort_by_cached_key(|mid| module_graph.relative_module_identifier(mid, context));
    modules
  }

  #[inline]
  pub fn has_federation_runtime(compilation: &Compilation, chunk: &ChunkUkey) -> bool {
    let mg = compilation.get_module_graph();
    let artifact = &compilation.build_chunk_graph_artifact;
    let mut saw_runtime_module = false;
    let mut chunk_runtime = None;

    for dep in &compilation.global_entry.include_dependencies {
      if mg.dependency_by_id(dep).dependency_type() != &DependencyType::FederationRuntime {
        continue;
      }
      let Some(module) = mg.module_identifier_by_dependency_id(dep) else {
        continue;
      };
      saw_runtime_module = true;
      if artifact.chunk_graph.is_module_in_chunk(module, *chunk) {
        return true;
      }
      let target_runtime =
        chunk_runtime.get_or_insert_with(|| artifact.chunk_by_ukey.expect_get(chunk).runtime());
      for module_chunk in artifact.chunk_graph.get_module_chunks(*module) {
        let runtime = artifact.chunk_by_ukey.expect_get(module_chunk).runtime();
        if target_runtime.iter().any(|r| runtime.contains(r)) {
          return true;
        }
      }
    }

    !saw_runtime_module
  }

  pub fn json_stringify<T: ?Sized + Serialize + fmt::Debug>(v: &T) -> String {
    simd_json::to_string(v).unwrap_or_else(|e| panic!("{e}: {v:?} should able to json stringify"))
  }

  pub fn module_identifier_namespace(runtime_mode: RuntimeMode) -> &'static str {
    match runtime_mode {
      RuntimeMode::Webpack => "webpack",
      RuntimeMode::Rspack => "rspack",
    }
  }

  pub fn runtime_require_scope_name(runtime_template: &RuntimeCodeTemplate) -> String {
    runtime_template.render_runtime_argument()
  }

  pub fn runtime_require_scope_requirement(compilation: &Compilation) -> RuntimeGlobals {
    if compilation.options.experiments.runtime_mode == RuntimeMode::Rspack {
      RuntimeGlobals::REQUIRE_SCOPE
    } else {
      RuntimeGlobals::default()
    }
  }

  pub fn module_require_scope_name(
    compilation: &Compilation,
    runtime_template: &mut ModuleCodeTemplate,
  ) -> String {
    if compilation.options.experiments.runtime_mode == RuntimeMode::Rspack {
      runtime_template
        .runtime_requirements_mut()
        .insert(RuntimeGlobals::REQUIRE_SCOPE);
      if runtime_template.render_mode() == RuntimeGlobalsRenderMode::RspackExport {
        runtime_template.render_runtime_globals(&RuntimeGlobals::REQUIRE)
      } else {
        runtime_template
          .render_runtime_variable(&RuntimeVariable::Context)
          .to_string()
      }
    } else {
      runtime_template.render_runtime_globals(&RuntimeGlobals::REQUIRE)
    }
  }
}
