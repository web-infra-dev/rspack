use std::{
  fmt,
  sync::{Arc, LazyLock},
};

use camino::Utf8Path as Path;
use regex::Regex;
use rspack_core::{
  BoxDependency, BoxModule, Compilation, CompilationParams, CompilerCompilation,
  CompilerFinishMake, Dependency, DependencyId, DependencyType, EntryOptions,
  ModuleFactoryCreateData, NormalModuleFactoryModule, NormalModuleFactoryModuleData, Plugin,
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
use crate::{ConsumeVersion, ShareScope, contextify_request};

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
  context: &str,
  keep: impl Fn(&RequestMatchKey) -> bool,
) -> Vec<ProvideSharedDependency> {
  let mut items = configs
    .iter()
    .filter(|(lookup_key, _)| keep(lookup_key))
    .flat_map(|(lookup_key, configs)| {
      configs
        .iter()
        .map(move |config| (lookup_key.request(), config))
    })
    .collect::<Vec<_>>();
  items.sort_by_cached_key(|(lookup_request, config)| {
    let request = config.request.as_deref().unwrap_or(lookup_request);
    (
      config.config_id,
      config.share_scope.identifier_key(),
      config.layer.as_deref().unwrap_or_default(),
      contextify_request(context, &config.share_key).into_owned(),
      contextify_request(context, request).into_owned(),
      config.version.to_string(),
    )
  });
  items
    .into_iter()
    .map(|(lookup_request, config)| {
      ProvideSharedDependency::new(
        config.share_scope.clone(),
        config.share_key.clone(),
        config.version.clone(),
        config
          .request
          .clone()
          .unwrap_or_else(|| lookup_request.to_string()),
        config.eager,
        config.singleton,
        config.required_version.clone(),
        config.strict_version,
        config.layer.clone(),
        config.tree_shaking_mode.clone(),
      )
      .with_request_origin(config.original_request.clone(), config.version_inferred)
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
  // Dependencies that requested each provider. They outlive a compilation so reused
  // modules keep their providers alive, and each is dropped once it leaves the graph.
  discoveries: RwLock<FxHashMap<RequestMatchKey, FxHashSet<DependencyId>>>,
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
      Default::default(),
    )
  }

  async fn collect_providers(
    &self,
    request: &str,
    effective_layer: Option<&str>,
    resource_data: &ResourceData,
    dependency_ids: &[DependencyId],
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
        .discoveries
        .write()
        .await
        .entry(RequestMatchKey::new(
          resource_data.resource(),
          config.layer.as_deref(),
        ))
        .or_default()
        .extend(dependency_ids.iter().copied());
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
  let static_keys: FxHashSet<RequestMatchKey> = self
    .provides
    .iter()
    .filter_map(|(request, config)| {
      let actual_request = config.request.as_deref().unwrap_or(request);
      (RELATIVE_REQUEST.is_match(actual_request) || ABSOLUTE_REQUEST.is_match(actual_request))
        .then(|| RequestMatchKey::new(actual_request, config.layer.as_deref()))
    })
    .collect();
  // A provider found in an earlier watch build stays only while a dependency that
  // requested it is still in the graph.
  {
    let module_graph = compilation.get_module_graph();
    self.discoveries.write().await.retain(|_, dependency_ids| {
      dependency_ids.retain(|id| {
        module_graph.get_parent_module(id).is_some()
          || module_graph.connection_by_dependency_id(id).is_some()
      });
      !dependency_ids.is_empty()
    });
  }
  let mut included = FxHashSet::default();
  loop {
    // Release the locks before building: included modules can discover more
    // providers through `normal_module_factory_module` on the same maps.
    let dependencies = {
      let resolved_provide_map = self.resolved_provide_map.read().await;
      let discoveries = self.discoveries.read().await;
      provide_dependencies(
        &resolved_provide_map,
        compilation.options.context.as_str(),
        |key| static_keys.contains(key) || discoveries.contains_key(key),
      )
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
async fn normal_module_factory_module<'a>(
  &self,
  data: &mut ModuleFactoryCreateData,
  module_data: &NormalModuleFactoryModuleData<'a>,
  module: &mut BoxModule,
) -> Result<()> {
  let effective_layer = module.get_layer().or(data.issuer_layer.as_ref());
  // Provide-shared includes must not keep their own provider alive.
  let dependency_ids: Vec<DependencyId> = data
    .dependencies
    .iter()
    .filter(|dep| {
      !matches!(
        dep.dependency_type(),
        DependencyType::ProvideSharedModule | DependencyType::ProvideModuleForShared
      )
    })
    .map(|dep| *dep.id())
    .collect();
  self
    .collect_providers(
      &data.request,
      effective_layer.map(String::as_str),
      module_data.resource_data,
      &dependency_ids,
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
