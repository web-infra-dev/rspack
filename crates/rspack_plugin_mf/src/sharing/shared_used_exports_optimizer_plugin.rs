use std::sync::{Arc, RwLock};

use rspack_collections::IdentifierSet;
use rspack_core::{
  ChunkUkey, Compilation, CompilationAdditionalTreeRuntimeRequirements,
  CompilationDependencyReferencedExports, CompilationOptimizeDependencies,
  CompilationProcessAssets, DependencyId, DependencyType, ExportsInfoArtifact, Module, ModuleGraph,
  ModuleType, Plugin, ProvidedExports, ReferencedExport, RuntimeGlobals, RuntimeModule,
  RuntimeModuleExt, RuntimeSpec, SideEffectsOptimizeArtifact,
  build_module_graph::BuildModuleGraphArtifact,
  is_exports_object_referenced, module_declared_side_effect_free,
  rspack_sources::{RawStringSource, SourceExt, SourceValue},
};
use rspack_error::{Diagnostic, Result};
use rspack_hook::{plugin, plugin_hook};
use rspack_intern::Atom;
use rspack_plugin_javascript::dependency::ESMImportSpecifierDependency;
use rustc_hash::{FxHashMap, FxHashSet};
use serde_json::Value;

use super::{
  RequestMatchKey, consume_shared_module::ConsumeSharedModule, find_exact_match, find_prefix_match,
  provide_shared_module::ProvideSharedModule, shared_dependency_ids,
  shared_used_exports_optimizer_runtime_module::SharedUsedExportsOptimizerRuntimeModule,
};
use crate::{ShareScope, SharedIdentity, container::container_entry_module::ContainerEntryModule};

fn shared_identity_from_module(module: &dyn Module) -> Option<SharedIdentity> {
  match module.module_type() {
    ModuleType::ConsumeShared => module
      .downcast_ref::<ConsumeSharedModule>()
      .map(ConsumeSharedModule::shared_identity),
    ModuleType::ProvideShared => module
      .downcast_ref::<ProvideSharedModule>()
      .map(ProvideSharedModule::shared_identity),
    ModuleType::ShareContainerShared => module
      .downcast_ref::<ContainerEntryModule>()?
      .shared_identity(),
    _ => None,
  }
}

fn shared_identity_from_output(
  share_key: &str,
  share_scope: Option<&ShareScope>,
  layer: Option<&str>,
) -> SharedIdentity {
  let default_scope = ShareScope::Single("default".to_string());
  SharedIdentity::new(share_scope.unwrap_or(&default_scope), share_key, layer)
}

fn share_scope_from_json(value: Option<&Value>) -> Option<Option<ShareScope>> {
  match value {
    None => Some(None),
    Some(Value::String(scope)) => Some(Some(ShareScope::Single(scope.clone()))),
    Some(Value::Array(scopes)) => scopes
      .iter()
      .map(|scope| scope.as_str().map(str::to_string))
      .collect::<Option<Vec<_>>>()
      .map(ShareScope::Multiple)
      .map(Some),
    Some(_) => None,
  }
}

fn update_shared_exports(
  content: &str,
  shared_referenced_exports: &FxHashMap<SharedIdentity, FxHashSet<String>>,
  update_reference_exports: bool,
) -> Option<String> {
  let mut root = serde_json::from_str::<Value>(content).ok()?;
  for shared in root.get_mut("shared")?.as_array_mut()? {
    let (share_key, share_scope, layer) = {
      let shared = shared.as_object()?;
      let share_key = shared.get("name")?.as_str()?;
      let share_scope = share_scope_from_json(shared.get("shareScope"))?;
      let layer = shared.get("layer").and_then(Value::as_str);
      (share_key, share_scope, layer)
    };
    let identity = shared_identity_from_output(share_key, share_scope.as_ref(), layer);
    let Some(exports_set) = shared_referenced_exports.get(&identity) else {
      continue;
    };
    let mut exports = exports_set.iter().cloned().collect::<Vec<_>>();
    exports.sort_unstable();
    let exports = exports.into_iter().map(Value::String).collect::<Vec<_>>();
    let shared = shared.as_object_mut()?;
    shared.insert("usedExports".to_string(), Value::Array(exports.clone()));
    if update_reference_exports {
      shared.insert("referenceExports".to_string(), Value::Array(exports));
    }
  }
  serde_json::to_string_pretty(&root).ok()
}

#[derive(Debug, Clone)]
pub struct OptimizeSharedConfig {
  pub share_key: String,
  pub tree_shaking: bool,
  pub used_exports: Vec<String>,
}

impl From<OptimizeSharedConfig> for EnhancedOptimizeSharedConfig {
  fn from(value: OptimizeSharedConfig) -> Self {
    Self {
      request: value.share_key.clone(),
      issuer_layer: None,
      share_scope: ShareScope::Single("default".to_string()),
      layer: None,
      share_key: value.share_key,
      tree_shaking: value.tree_shaking,
      used_exports: value.used_exports,
    }
  }
}

#[derive(Debug, Clone)]
pub struct SharedUsedExportsOptimizerPluginOptions {
  pub shared: Vec<OptimizeSharedConfig>,
  pub inject_tree_shaking_used_exports: bool,
  pub stats_file_name: Option<String>,
  pub manifest_file_name: Option<String>,
}

impl From<SharedUsedExportsOptimizerPluginOptions>
  for EnhancedSharedUsedExportsOptimizerPluginOptions
{
  fn from(value: SharedUsedExportsOptimizerPluginOptions) -> Self {
    Self {
      shared: value.shared.into_iter().map(Into::into).collect(),
      inject_tree_shaking_used_exports: value.inject_tree_shaking_used_exports,
      stats_file_name: value.stats_file_name,
      manifest_file_name: value.manifest_file_name,
    }
  }
}

/// Export-usage configuration keyed by request, share scope, and layer.
/// Cloned with plugin options when the optimizer is cloned.
#[derive(Debug, Clone)]
pub struct EnhancedOptimizeSharedConfig {
  pub request: String,
  pub issuer_layer: Option<String>,
  pub share_key: String,
  pub share_scope: ShareScope,
  pub layer: Option<String>,
  pub tree_shaking: bool,
  pub used_exports: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct EnhancedSharedUsedExportsOptimizerPluginOptions {
  pub shared: Vec<EnhancedOptimizeSharedConfig>,
  pub inject_tree_shaking_used_exports: bool,
  pub stats_file_name: Option<String>,
  pub manifest_file_name: Option<String>,
}

#[derive(Debug, Clone)]
struct SharedEntryData {
  used_exports: Vec<Atom>,
}

#[plugin]
#[derive(Debug, Clone)]
pub struct SharedUsedExportsOptimizerPlugin {
  shared_map: FxHashMap<SharedIdentity, SharedEntryData>,
  request_map: FxHashMap<RequestMatchKey, Vec<SharedIdentity>>,
  prefix_request_map: Vec<(RequestMatchKey, Vec<SharedIdentity>)>,
  expanded_shared_map: Arc<RwLock<FxHashMap<SharedIdentity, SharedEntryData>>>,
  shared_referenced_exports: Arc<RwLock<FxHashMap<SharedIdentity, FxHashSet<String>>>>,
  /// Shared modules whose whole exports object is referenced somewhere.
  fully_referenced_shared: Arc<RwLock<FxHashSet<SharedIdentity>>>,
  inject_tree_shaking_used_exports: bool,
  stats_file_name: Option<String>,
  manifest_file_name: Option<String>,
}

impl SharedUsedExportsOptimizerPlugin {
  pub fn new(options: SharedUsedExportsOptimizerPluginOptions) -> Self {
    Self::new_enhanced(options.into())
  }

  pub fn new_enhanced(options: EnhancedSharedUsedExportsOptimizerPluginOptions) -> Self {
    let mut shared_map: FxHashMap<SharedIdentity, SharedEntryData> = FxHashMap::default();
    let mut request_map: FxHashMap<RequestMatchKey, Vec<SharedIdentity>> = FxHashMap::default();
    let inject_tree_shaking_used_exports = options.inject_tree_shaking_used_exports;
    for config in options.shared {
      let atoms = config
        .used_exports
        .into_iter()
        .map(Atom::from)
        .collect::<Vec<_>>();
      let identity = SharedIdentity::new(
        &config.share_scope,
        &config.share_key,
        config.layer.as_deref(),
      );
      let identities = request_map
        .entry(RequestMatchKey::new(
          &config.request,
          config.issuer_layer.as_deref(),
        ))
        .or_default();
      if !config.tree_shaking {
        continue;
      }
      if !identities.contains(&identity) {
        identities.push(identity.clone());
      }
      shared_map
        .entry(identity)
        .or_insert_with(|| SharedEntryData {
          used_exports: vec![],
        })
        .used_exports
        .extend(atoms);
    }

    let prefix_request_map = request_map
      .iter()
      .filter(|(key, _)| key.request().ends_with('/'))
      .map(|(key, identities)| (key.clone(), identities.clone()))
      .collect();
    let shared_referenced_exports = Arc::new(RwLock::new(FxHashMap::<
      SharedIdentity,
      FxHashSet<String>,
    >::default()));

    Self::new_inner(
      shared_map,
      request_map,
      prefix_request_map,
      Default::default(),
      shared_referenced_exports,
      Default::default(),
      inject_tree_shaking_used_exports,
      options.stats_file_name,
      options.manifest_file_name,
    )
  }

  fn apply_custom_exports(&self) {
    let mut shared_referenced_exports = self
      .shared_referenced_exports
      .write()
      .expect("lock poisoned");
    let expanded_shared_map = self.expanded_shared_map.read().expect("lock poisoned");
    for (share_key, shared_entry_data) in self.shared_map.iter().chain(expanded_shared_map.iter()) {
      let export_set = shared_referenced_exports
        .entry(share_key.clone())
        .or_default();
      for used_export in &shared_entry_data.used_exports {
        export_set.insert(used_export.to_string());
      }
    }
  }
}

#[plugin_hook(
  CompilationOptimizeDependencies for SharedUsedExportsOptimizerPlugin,
  stage = 1
)]
async fn optimize_dependencies(
  &self,
  _compilation: &Compilation,
  _side_effects_optimize_artifact: &mut SideEffectsOptimizeArtifact,
  build_module_graph_artifact: &mut BuildModuleGraphArtifact,
  exports_info_artifact: &mut ExportsInfoArtifact,
  _diagnostics: &mut Vec<Diagnostic>,
) -> Result<Option<bool>> {
  let module_graph = build_module_graph_artifact.get_module_graph();
  self.apply_custom_exports();
  let fully_referenced_shared = self
    .fully_referenced_shared
    .read()
    .expect("lock poisoned")
    .clone();
  // Another share key can provide the same module.
  let fully_referenced_modules = module_graph
    .modules()
    .filter(|(_, module)| {
      shared_identity_from_module(module.as_ref())
        .is_some_and(|identity| fully_referenced_shared.contains(&identity))
    })
    .flat_map(|(_, module)| shared_dependency_ids(module.as_ref()))
    .filter_map(|id| module_graph.module_identifier_by_dependency_id(id))
    .copied()
    .collect::<IdentifierSet>();
  let mut exports_info_reset = false;
  for (_, module) in module_graph.modules() {
    let Some(shared_identity) = shared_identity_from_module(module.as_ref()) else {
      continue;
    };

    if shared_identity.share_key.is_empty() {
      continue;
    }

    let runtime_reference_exports = {
      self
        .shared_referenced_exports
        .read()
        .expect("lock poisoned")
        .get(&shared_identity)
        .cloned()
    };
    if !self.shared_map.contains_key(&shared_identity)
      && !self
        .expanded_shared_map
        .read()
        .expect("lock poisoned")
        .contains_key(&shared_identity)
    {
      continue;
    }
    let Some(runtime_reference_exports) = runtime_reference_exports else {
      continue;
    };
    if runtime_reference_exports.is_empty() {
      continue;
    }
    let mut modules_to_process = shared_dependency_ids(module.as_ref())
      .filter_map(|id| module_graph.module_identifier_by_dependency_id(id))
      .peekable();
    let Some(&real_shared_identifier) = modules_to_process.peek() else {
      continue;
    };
    let is_side_effect_free = module_graph
      .module_by_identifier(real_shared_identifier)
      .and_then(|module| module_declared_side_effect_free(module.as_ref()))
      .unwrap_or(false);
    if !is_side_effect_free {
      if let Ok(mut shared_referenced_exports) = self.shared_referenced_exports.write()
        && let Some(set) = shared_referenced_exports.get_mut(&shared_identity)
      {
        set.clear();
      }
      continue;
    }

    // The names recorded next to a reference to the whole exports object don't
    // narrow it: every export is used.
    if fully_referenced_modules.contains(real_shared_identifier) {
      if fully_referenced_shared.contains(&shared_identity)
        && let Ok(mut shared_referenced_exports) = self.shared_referenced_exports.write()
        && let Some(set) = shared_referenced_exports.get_mut(&shared_identity)
      {
        match exports_info_artifact
          .get_exports_info_data(real_shared_identifier)
          .get_provided_exports()
        {
          ProvidedExports::ProvidedNames(names) => {
            set.extend(names.iter().map(|name| name.to_string()));
          }
          _ => set.clear(),
        }
      }
      continue;
    }

    if !exports_info_reset {
      exports_info_artifact.reset_all_exports_info_used();
      exports_info_reset = true;
    }
    for module_id in modules_to_process {
      let exports_info_data = exports_info_artifact.get_exports_info_data_mut(module_id);

      for export_name in &runtime_reference_exports {
        let export_atom = Atom::from(export_name.as_str());
        if let Some(export_info) = exports_info_data.named_exports_mut(&export_atom) {
          export_info.set_used(rspack_core::UsageState::Used, None);
        }
      }
    }

    let exports_info_data = exports_info_artifact.get_exports_info_data_mut(real_shared_identifier);
    let exports_view = exports_info_data.exports();
    let can_update_module_used_stage = !exports_view.is_empty()
      && exports_view.iter().all(|(name, export_info)| {
        matches!(
          export_info.get_used(None),
          rspack_core::UsageState::Unknown | rspack_core::UsageState::Unused
        ) || runtime_reference_exports.contains(name.as_str())
      });
    if !can_update_module_used_stage {
      continue;
    }
    for export_info in exports_info_data.exports_mut().values_mut() {
      export_info.set_used_conditionally(
        |used| *used == rspack_core::UsageState::Unknown,
        rspack_core::UsageState::Unused,
        None,
      );
      export_info.set_can_mangle_provide(Some(false));
      export_info.set_can_mangle_use(Some(false));
    }
  }

  Ok(None)
}

#[plugin_hook(CompilationProcessAssets for SharedUsedExportsOptimizerPlugin, stage = 1)]
async fn process_assets(&self, compilation: &mut Compilation) -> Result<()> {
  let shared_referenced_exports = self
    .shared_referenced_exports
    .read()
    .expect("lock poisoned");
  for (file_name, update_reference_exports) in [
    (&self.stats_file_name, false),
    (&self.manifest_file_name, true),
  ] {
    if let Some(file_name) = file_name
      && let Some(file) = compilation.assets().get(file_name)
      && let Some(source) = file.get_source()
      && let SourceValue::String(content) = source.source()
      && let Some(updated_content) = update_shared_exports(
        &content,
        &shared_referenced_exports,
        update_reference_exports,
      )
    {
      compilation.update_asset(file_name, |_, info| {
        Ok((RawStringSource::from(updated_content).boxed(), info))
      })?;
    }
  }

  Ok(())
}

#[plugin_hook(
  CompilationAdditionalTreeRuntimeRequirements for SharedUsedExportsOptimizerPlugin
)]
async fn additional_tree_runtime_requirements(
  &self,
  compilation: &Compilation,
  chunk_ukey: &ChunkUkey,
  runtime_requirements: &mut RuntimeGlobals,
  runtime_modules: &mut Vec<Box<dyn RuntimeModule>>,
) -> Result<()> {
  if self.shared_map.is_empty() || !crate::utils::has_federation_runtime(compilation, chunk_ukey) {
    return Ok(());
  }

  runtime_requirements.insert(RuntimeGlobals::RUNTIME_ID);
  runtime_modules.push(
    SharedUsedExportsOptimizerRuntimeModule::new(
      &compilation.runtime_template,
      Arc::new(
        self
          .shared_referenced_exports
          .read()
          .expect("lock poisoned")
          .clone(),
      ),
    )
    .boxed(),
  );

  Ok(())
}

#[plugin_hook(CompilationDependencyReferencedExports for SharedUsedExportsOptimizerPlugin,tracing=false)]
fn dependency_referenced_exports(
  &self,
  compilation: &Compilation,
  dependency_id: &DependencyId,
  referenced_exports: &Option<Vec<ReferencedExport>>,
  _runtime: Option<&RuntimeSpec>,
  module_graph: Option<&ModuleGraph>,
) -> Result<()> {
  let module_graph = module_graph.unwrap_or_else(|| compilation.get_module_graph());
  if referenced_exports.is_none() {
    return Ok(());
  }
  let Some(exports) = referenced_exports else {
    return Ok(());
  };

  let dependency = module_graph.dependency_by_id(dependency_id);

  let Some(module_dependency) = dependency.as_module_dependency() else {
    return Ok(());
  };

  let request = module_dependency.request();
  let issuer_layer = module_graph
    .get_parent_module(dependency_id)
    .and_then(|identifier| module_graph.module_by_identifier(identifier))
    .and_then(|module| module.get_layer())
    .map(|layer| layer.as_str());
  let shared_identities =
    if let Some(identities) = find_exact_match(&self.request_map, request, issuer_layer) {
      identities.clone()
    } else if let Some((identities, remainder)) =
      find_prefix_match(&self.prefix_request_map, request, issuer_layer)
    {
      let mut expanded_shared_map = self.expanded_shared_map.write().expect("lock poisoned");
      identities
        .iter()
        .map(|identity| {
          let expanded = SharedIdentity {
            share_key: identity.share_key.clone() + remainder,
            ..identity.clone()
          };
          if let Some(shared_entry) = self.shared_map.get(identity) {
            let expanded_entry = expanded_shared_map
              .entry(expanded.clone())
              .or_insert_with(|| SharedEntryData {
                used_exports: vec![],
              });
            for export in &shared_entry.used_exports {
              if !expanded_entry.used_exports.contains(export) {
                expanded_entry.used_exports.push(export.clone());
              }
            }
          }
          expanded
        })
        .collect()
    } else {
      return Ok(());
    };
  if shared_identities.is_empty() {
    return Ok(());
  }
  let mut final_exports = exports.clone();
  let mut fully_referenced = exports.iter().any(|export| export.name.is_empty());
  if (exports.is_empty() || is_exports_object_referenced(exports))
    && let Some(esm_dep) = dependency
      .as_any()
      .downcast_ref::<ESMImportSpecifierDependency>()
  {
    let ids = esm_dep.get_ids(module_graph);
    final_exports = esm_dep.get_referenced_exports_in_destructuring(Some(ids));
    // `default` can be the exports object of a CommonJS module, so `lib.a` only
    // references `a`, and `const {} = lib` none of its exports.
    if ids.first().is_some_and(|id| id == "default")
      && !esm_dep.is_awaited()
      && final_exports
        .iter()
        .all(|export| export.name.len() > 1 || export.only_properties())
    {
      fully_referenced = false;
    }
  }
  // The modules that provide a shared module always reference all of it.
  if fully_referenced
    && !matches!(
      dependency.dependency_type(),
      DependencyType::ConsumeSharedFallback
        | DependencyType::ProvideModuleForShared
        | DependencyType::ShareContainerFallback
    )
  {
    self
      .fully_referenced_shared
      .write()
      .expect("lock poisoned")
      .extend(shared_identities.iter().cloned());
  }

  let mut shared_referenced_exports = self
    .shared_referenced_exports
    .write()
    .expect("lock poisoned");
  for shared_identity in shared_identities {
    let export_set = shared_referenced_exports
      .entry(shared_identity)
      .or_default();

    for referenced in &final_exports {
      if referenced.name.is_empty() {
        continue;
      }
      for atom in &referenced.name {
        export_set.insert(atom.to_string());
      }
    }
  }
  Ok(())
}

impl Plugin for SharedUsedExportsOptimizerPlugin {
  fn name(&self) -> &'static str {
    "rspack.sharing.SharedUsedExportsOptimizerPlugin"
  }

  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    if self.shared_map.is_empty() {
      return Ok(());
    }
    ctx
      .compilation_hooks
      .dependency_referenced_exports
      .tap(dependency_referenced_exports::new(self));
    ctx
      .compilation_hooks
      .optimize_dependencies
      .tap(optimize_dependencies::new(self));
    ctx
      .compilation_hooks
      .process_assets
      .tap(process_assets::new(self));
    if self.inject_tree_shaking_used_exports {
      ctx
        .compilation_hooks
        .additional_tree_runtime_requirements
        .tap(additional_tree_runtime_requirements::new(self));
    }
    Ok(())
  }
}
