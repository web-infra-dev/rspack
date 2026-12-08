use std::{
  fmt,
  sync::{Arc, LazyLock},
};

use camino::Utf8Path as Path;
use regex::Regex;
use rspack_collections::IdentifierSet;
use rspack_core::{
  BoxDependency, BoxModule, CacheOptions, Compilation, CompilationParams, CompilerCompilation,
  CompilerFinishMake, Dependency, DependencyId, DependencyType, EntryOptions,
  ModuleFactoryCreateData, NormalModule, NormalModuleCreateData, NormalModuleFactoryModule, Plugin,
};
use rspack_error::{Diagnostic, Result};
use rspack_hook::{plugin, plugin_hook};
use rspack_loader_runner::ResourceData;
use rustc_hash::{FxHashMap, FxHashSet};
use tokio::sync::RwLock;

use super::{
  RequestMatchKey, find_ancestor_description_data, find_exact_match, find_prefix_match,
  provide_shared_dependency::ProvideSharedDependency,
  provide_shared_module_factory::ProvideSharedModuleFactory,
};
use crate::{ConsumeVersion, ShareScope};

static RELATIVE_REQUEST: LazyLock<Regex> =
  LazyLock::new(|| Regex::new(r"^(\/|[A-Za-z]:\\|\\\\|\.\.?(\/|$))").expect("Invalid regex"));
static ABSOLUTE_REQUEST: LazyLock<Regex> =
  LazyLock::new(|| Regex::new(r"^(\/|[A-Za-z]:\\|\\\\)").expect("Invalid regex"));

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvideOptions {
  pub share_key: String,
  pub share_scope: ShareScope,
  pub version: Option<ProvideVersion>,
  pub eager: bool,
  pub singleton: Option<bool>,
  pub required_version: Option<ConsumeVersion>,
  pub strict_version: Option<bool>,
  pub tree_shaking_mode: Option<String>,
}

impl From<ProvideOptions> for EnhancedProvideOptions {
  fn from(value: ProvideOptions) -> Self {
    Self {
      request: None,
      layer: None,
      share_key: value.share_key,
      share_scope: value.share_scope,
      version: value.version,
      eager: value.eager,
      singleton: value.singleton,
      required_version: value.required_version,
      strict_version: value.strict_version,
      tree_shaking_mode: value.tree_shaking_mode,
    }
  }
}

/// Provider options with an optional request override and compilation layer.
/// Cloned to retain each configuration in exact and prefix matching maps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnhancedProvideOptions {
  pub request: Option<String>,
  pub layer: Option<String>,
  pub share_key: String,
  pub share_scope: ShareScope,
  pub version: Option<ProvideVersion>,
  pub eager: bool,
  pub singleton: Option<bool>,
  pub required_version: Option<ConsumeVersion>,
  pub strict_version: Option<bool>,
  pub tree_shaking_mode: Option<String>,
}

/// Cloning keeps the configured import together with its resolved provider metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionedProvideOptions {
  config_id: usize,
  original_request: String,
  version_inferred: bool,
  pub request: Option<String>,
  pub layer: Option<String>,
  pub share_key: String,
  pub share_scope: ShareScope,
  pub version: ProvideVersion,
  pub eager: bool,
  pub singleton: Option<bool>,
  pub required_version: Option<ConsumeVersion>,
  pub strict_version: Option<bool>,
  pub tree_shaking_mode: Option<String>,
}

/// Cloned with its ID when a configuration enters a matching map.
#[derive(Debug, Clone, PartialEq, Eq)]
struct NormalizedProvideOptions {
  config_id: usize,
  options: EnhancedProvideOptions,
}

impl std::ops::Deref for NormalizedProvideOptions {
  type Target = EnhancedProvideOptions;

  fn deref(&self) -> &Self::Target {
    &self.options
  }
}

impl NormalizedProvideOptions {
  fn to_versioned(&self, request: &str) -> VersionedProvideOptions {
    VersionedProvideOptions {
      config_id: self.config_id,
      original_request: request.to_string(),
      version_inferred: self.version.is_none(),
      request: self.request.clone(),
      layer: self.layer.clone(),
      share_key: self.share_key.clone(),
      share_scope: self.share_scope.clone(),
      version: self.version.clone().unwrap_or_default(),
      eager: self.eager,
      singleton: self.singleton,
      required_version: self.required_version.clone(),
      strict_version: self.strict_version,
      tree_shaking_mode: self.tree_shaking_mode.clone(),
    }
  }
}

#[rspack_cacheable::cacheable]
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash)]
pub enum ProvideVersion {
  Version(String),
  #[default]
  False,
}

impl fmt::Display for ProvideVersion {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      ProvideVersion::Version(v) => write!(f, "{v}"),
      ProvideVersion::False => write!(f, "0"),
    }
  }
}

fn insert_unique_config<T: PartialEq>(
  configs: &mut FxHashMap<RequestMatchKey, Vec<T>>,
  key: RequestMatchKey,
  config: T,
) {
  let entries = configs.entry(key).or_default();
  if !entries.contains(&config) {
    entries.push(config);
  }
}

fn insert_resolved_config(
  configs: &mut FxHashMap<RequestMatchKey, Vec<VersionedProvideOptions>>,
  key: RequestMatchKey,
  config: VersionedProvideOptions,
) {
  let entries = configs.entry(key).or_default();
  if let Some(existing) = entries
    .iter_mut()
    .find(|existing| existing.config_id == config.config_id)
  {
    *existing = config;
  } else {
    entries.push(config);
  }
}

fn insert_unique_prefix_config<T: PartialEq>(
  configs: &mut Vec<(RequestMatchKey, Vec<T>)>,
  key: RequestMatchKey,
  config: T,
) {
  if let Some((_, entries)) = configs.iter_mut().find(|(existing, _)| existing == &key) {
    if !entries.contains(&config) {
      entries.push(config);
    }
  } else {
    configs.push((key, vec![config]));
  }
}

fn provide_dependencies(
  configs: &FxHashMap<RequestMatchKey, Vec<VersionedProvideOptions>>,
  keep: impl Fn(&RequestMatchKey) -> bool,
) -> Vec<ProvideSharedDependency> {
  configs
    .iter()
    .filter(|(lookup_key, _)| keep(lookup_key))
    .flat_map(|(lookup_key, configs)| {
      configs.iter().map(move |config| {
        ProvideSharedDependency::new(
          config.share_scope.clone(),
          config.share_key.clone(),
          config.version.clone(),
          config
            .request
            .clone()
            .unwrap_or_else(|| lookup_key.request().to_string()),
          config.eager,
          config.singleton,
          config.required_version.clone(),
          config.strict_version,
          config.layer.clone(),
          config.tree_shaking_mode.clone(),
        )
        .with_request_origin(config.original_request.clone(), config.version_inferred)
      })
    })
    .collect()
}

#[plugin]
#[derive(Debug)]
pub struct ProvideSharedPlugin {
  provides: Vec<(String, NormalizedProvideOptions)>,
  resolved_provide_map: RwLock<FxHashMap<RequestMatchKey, Vec<VersionedProvideOptions>>>,
  match_provides: RwLock<FxHashMap<RequestMatchKey, Vec<NormalizedProvideOptions>>>,
  prefix_match_provides: RwLock<Vec<(RequestMatchKey, Vec<NormalizedProvideOptions>)>>,
}

impl ProvideSharedPlugin {
  pub fn new(provides: Vec<(String, ProvideOptions)>) -> Self {
    Self::new_enhanced(
      provides
        .into_iter()
        .map(|(key, options)| (key, options.into()))
        .collect(),
    )
  }

  pub fn new_enhanced(provides: Vec<(String, EnhancedProvideOptions)>) -> Self {
    let provides = provides
      .into_iter()
      .enumerate()
      .map(|(config_id, (key, options))| (key, NormalizedProvideOptions { config_id, options }))
      .collect();
    Self::new_inner(
      provides,
      Default::default(),
      Default::default(),
      Default::default(),
    )
  }

  async fn collect_providers(
    &self,
    request: &str,
    effective_layer: Option<&str>,
    resource_data: &ResourceData,
    mut add_diagnostic: impl FnMut(Diagnostic),
  ) {
    let mut matched = {
      let match_provides = self.match_provides.read().await;
      find_exact_match(&match_provides, request, effective_layer)
        .cloned()
        .unwrap_or_default()
    };
    let prefix_match = {
      let prefix_match_provides = self.prefix_match_provides.read().await;
      find_prefix_match(&prefix_match_provides, request, effective_layer)
        .map(|(config, remainder)| (config.clone(), remainder.to_string()))
    };
    if let Some((configs, remainder)) = prefix_match {
      for mut config in configs {
        config.options.share_key.push_str(&remainder);
        matched.push(config);
      }
    }
    for config in matched {
      self
        .provide_shared_module(
          config.config_id,
          request,
          &config.share_key,
          &config.share_scope,
          config.version.as_ref(),
          config.eager,
          config.singleton,
          config.required_version.clone(),
          config.strict_version,
          config.tree_shaking_mode.clone(),
          config.layer.clone(),
          resource_data.resource(),
          resource_data,
          &mut add_diagnostic,
        )
        .await;
    }
  }

  async fn collect_restored_providers(
    &self,
    compilation: &Compilation,
    visited_entries: &mut FxHashSet<DependencyId>,
    visited_modules: &mut IdentifierSet,
  ) {
    let artifact = &compilation.build_module_graph_artifact;
    let graph = artifact.get_module_graph();
    let mut dependencies = compilation
      .entries
      .values()
      .chain(std::iter::once(&compilation.global_entry))
      .flat_map(|entry| entry.all_dependencies())
      .copied()
      .filter(|dep_id| visited_entries.insert(*dep_id))
      .collect::<Vec<_>>();
    while let Some(dep_id) = dependencies.pop() {
      let Some(module) = graph.get_module_by_dependency_id(&dep_id) else {
        continue;
      };
      let module_id = module.identifier();
      if visited_modules.insert(module_id) {
        dependencies.extend(
          graph
            .get_outgoing_connections(&module_id)
            .map(|connection| connection.dependency_id),
        );
      }
      if artifact.affected_dependencies.added().contains(&dep_id)
        || artifact.affected_dependencies.updated().contains(&dep_id)
        || !artifact
          .factorize_info(&dep_id)
          .is_some_and(|info| info.owner_dep_id() == dep_id)
      {
        continue;
      }
      let (Some(normal_module), Some(dependency)) = (
        module.as_any().downcast_ref::<NormalModule>(),
        graph.dependency_by_id(&dep_id).as_module_dependency(),
      ) else {
        continue;
      };
      let layer = module
        .get_layer()
        .or_else(|| dependency.get_layer())
        .or_else(|| {
          graph
            .get_parent_module(&dep_id)
            .and_then(|parent| graph.module_by_identifier(parent))
            .and_then(|parent| parent.get_layer())
        });
      self
        .collect_providers(
          dependency.request(),
          layer.map(String::as_str),
          normal_module.resource_resolved_data(),
          |_| {},
        )
        .await;
    }
  }

  /// For secondary entry points (e.g. `@mui/material/styles`) whose own
  /// `package.json` has no `version`, walk up to the parent package and use
  /// its version — but only when the shared key matches
  /// `<parent_name>/<relative_path>`.
  fn find_parent_package_version(description_path: &Path, share_key: &str) -> Option<String> {
    let entry_dir = if description_path
      .file_name()
      .is_some_and(|name| name == "package.json")
    {
      description_path.parent()?
    } else {
      description_path
    };

    find_ancestor_description_data(entry_dir, |dir, parent| {
      let parent_name = parent.get("name").and_then(|n| n.as_str())?;
      let parent_version = parent.get("version").and_then(|v| v.as_str())?;
      let rel = entry_dir.strip_prefix(dir).ok()?;
      let rel_posix: String = rel
        .components()
        .map(|c| c.as_str())
        .collect::<Vec<_>>()
        .join("/");
      let expected_key = format!("{parent_name}/{rel_posix}");
      (share_key == expected_key).then(|| parent_version.to_string())
    })
  }

  #[allow(clippy::too_many_arguments)]
  pub async fn provide_shared_module(
    &self,
    config_id: usize,
    key: &str,
    share_key: &str,
    share_scope: &ShareScope,
    version: Option<&ProvideVersion>,
    eager: bool,
    singleton: Option<bool>,
    required_version: Option<ConsumeVersion>,
    strict_version: Option<bool>,
    tree_shaking_mode: Option<String>,
    layer: Option<String>,
    resource: &str,
    resource_data: &ResourceData,
    mut add_diagnostic: impl FnMut(Diagnostic),
  ) {
    let title = "rspack.ProvideSharedPlugin";
    let error_header = "No version specified and unable to automatically determine one.";
    let lookup_key = RequestMatchKey::new(resource, layer.as_deref());
    // Same fast path as webpack's `resolvedProvideMap.has(lookupKey)`: a resource
    // already resolved for this config skips the version lookup and the write lock.
    if self
      .resolved_provide_map
      .read()
      .await
      .get(&lookup_key)
      .is_some_and(|configs| configs.iter().any(|config| config.config_id == config_id))
    {
      return;
    }
    let version_inferred = version.is_none();
    let version = if let Some(version) = version {
      version.to_owned()
    } else if let Some(description) = resource_data.description() {
      let version = description
        .json()
        .as_object()
        .and_then(|d| d.get("version"))
        .and_then(|v| v.as_str())
        .map(|v| v.to_string())
        .or_else(|| Self::find_parent_package_version(description.path(), share_key));

      match version {
        Some(version) => ProvideVersion::Version(version),
        None => {
          add_diagnostic(Diagnostic::warn(
            title.to_string(),
            format!(
              "{error_header} No version in description file (usually package.json). Add version to description file {}, or manually specify version in shared config. shared module {key} -> {resource}",
              description.path()
            ),
          ));
          ProvideVersion::False
        }
      }
    } else {
      add_diagnostic(Diagnostic::warn(
        title.to_string(),
        format!(
          "{error_header} No description file (usually package.json) found. Add description file with name and version, or manually specify version in shared config. shared module {key} -> {resource}"
        ),
      ));
      ProvideVersion::False
    };

    let mut resolved_provide_map = self.resolved_provide_map.write().await;
    insert_resolved_config(
      &mut resolved_provide_map,
      lookup_key,
      VersionedProvideOptions {
        config_id,
        original_request: key.to_string(),
        version_inferred,
        request: Some(resource.to_string()),
        layer,
        share_key: share_key.to_string(),
        share_scope: share_scope.clone(),
        version,
        eager,
        singleton,
        strict_version,
        required_version,
        tree_shaking_mode,
      },
    );
  }
}

#[plugin_hook(CompilerCompilation for ProvideSharedPlugin)]
async fn compilation(
  &self,
  compilation: &mut Compilation,
  params: &mut CompilationParams,
) -> Result<()> {
  compilation.set_dependency_factory(
    DependencyType::ProvideModuleForShared,
    params.normal_module_factory.clone(),
  );
  compilation.set_dependency_factory(
    DependencyType::ProvideSharedModule,
    Arc::new(ProvideSharedModuleFactory::default()),
  );

  let mut resolved_provide_map = self.resolved_provide_map.write().await;
  let mut match_provides = self.match_provides.write().await;
  let mut prefix_match_provides = self.prefix_match_provides.write().await;
  match_provides.clear();
  prefix_match_provides.clear();
  for (request, config) in &self.provides {
    let actual_request = config.request.as_deref().unwrap_or(request);
    let lookup_key = RequestMatchKey::new(actual_request, config.layer.as_deref());
    if RELATIVE_REQUEST.is_match(actual_request) || ABSOLUTE_REQUEST.is_match(actual_request) {
      insert_resolved_config(
        &mut resolved_provide_map,
        lookup_key,
        config.to_versioned(actual_request),
      );
    } else if actual_request.ends_with('/') {
      insert_unique_prefix_config(&mut prefix_match_provides, lookup_key, config.clone());
    } else {
      insert_unique_config(&mut match_provides, lookup_key, config.clone());
    }
  }
  Ok(())
}

#[plugin_hook(CompilerFinishMake for ProvideSharedPlugin)]
async fn finish_make(&self, compilation: &mut Compilation) -> Result<()> {
  let restore_providers = !compilation.is_rebuild
    && matches!(&compilation.options.cache, CacheOptions::Persistent(_))
    && !compilation.options.experiments.new_cache.is_enabled()
    && (!self.match_provides.read().await.is_empty()
      || !self.prefix_match_provides.read().await.is_empty());
  let static_keys: FxHashSet<RequestMatchKey> = self
    .provides
    .iter()
    .filter_map(|(request, config)| {
      let actual_request = config.request.as_deref().unwrap_or(request);
      (RELATIVE_REQUEST.is_match(actual_request) || ABSOLUTE_REQUEST.is_match(actual_request))
        .then(|| RequestMatchKey::new(actual_request, config.layer.as_deref()))
    })
    .collect();
  let mut visited_entries = FxHashSet::default();
  let mut visited_modules = IdentifierSet::default();
  let mut included = FxHashSet::default();
  loop {
    if restore_providers {
      self
        .collect_restored_providers(compilation, &mut visited_entries, &mut visited_modules)
        .await;
    }
    // A provider discovered in an earlier watch build can outlive its module.
    // Re-add only providers whose resource is still in the module graph.
    let live_resources: FxHashSet<String> = compilation
      .get_module_graph()
      .modules()
      .filter_map(|(_, module)| {
        module
          .as_ref()
          .as_any()
          .downcast_ref::<NormalModule>()
          .map(|m| m.resource_resolved_data().resource().to_string())
      })
      .collect();
    // Release the lock before building: included modules can discover more
    // providers through `normal_module_factory_module` on the same map.
    let dependencies = {
      let resolved_provide_map = self.resolved_provide_map.read().await;
      provide_dependencies(&resolved_provide_map, |key| {
        static_keys.contains(key) || live_resources.contains(key.request())
      })
    };
    let entries = dependencies
      .into_iter()
      .filter(|dependency| {
        included.insert(
          dependency
            .resource_identifier()
            .expect("provided dependencies have a resource identifier")
            .to_string(),
        )
      })
      .map(|dependency| {
        (
          BoxDependency::new(dependency),
          EntryOptions {
            name: None,
            ..Default::default()
          },
        )
      })
      .collect::<Vec<_>>();
    if entries.is_empty() {
      break;
    }
    compilation.add_include(entries).await?;
  }
  Ok(())
}

#[plugin_hook(NormalModuleFactoryModule for ProvideSharedPlugin)]
async fn normal_module_factory_module(
  &self,
  data: &mut ModuleFactoryCreateData,
  create_data: &NormalModuleCreateData,
  module: &mut BoxModule,
) -> Result<()> {
  let effective_layer = module.get_layer().or(data.issuer_layer.as_ref());
  self
    .collect_providers(
      &data.request,
      effective_layer.map(String::as_str),
      create_data.resource_resolve_data(),
      |diagnostic| data.diagnostics.push(diagnostic),
    )
    .await;
  Ok(())
}

impl Plugin for ProvideSharedPlugin {
  fn name(&self) -> &'static str {
    "rspack.ProvideSharedPlugin"
  }

  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx.compiler_hooks.compilation.tap(compilation::new(self));
    ctx.compiler_hooks.finish_make.tap(finish_make::new(self));
    ctx
      .normal_module_factory_hooks
      .module
      .tap(normal_module_factory_module::new(self));
    Ok(())
  }
}
