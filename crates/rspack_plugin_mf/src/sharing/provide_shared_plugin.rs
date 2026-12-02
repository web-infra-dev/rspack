use std::{
  fmt,
  path::Path,
  sync::{Arc, LazyLock},
};

use regex::Regex;
use rspack_core::{
  BoxDependency, BoxModule, Compilation, CompilationParams, CompilerCompilation,
  CompilerFinishMake, DependencyType, EntryOptions, ModuleFactoryCreateData,
  NormalModuleCreateData, NormalModuleFactoryModule, Plugin,
};
use rspack_error::{Diagnostic, Result};
use rspack_hook::{plugin, plugin_hook};
use rspack_loader_runner::ResourceData;
use rustc_hash::FxHashMap;
use tokio::sync::RwLock;

use super::{
  find_ancestor_description_data, provide_shared_dependency::ProvideSharedDependency,
  provide_shared_module_factory::ProvideSharedModuleFactory,
};
use crate::{ConsumeVersion, ShareScope};

static RELATIVE_REQUEST: LazyLock<Regex> =
  LazyLock::new(|| Regex::new(r"^(\/|[A-Za-z]:\\|\\\\|\.\.?(\/|$))").expect("Invalid regex"));
static ABSOLUTE_REQUEST: LazyLock<Regex> =
  LazyLock::new(|| Regex::new(r"^(\/|[A-Za-z]:\\|\\\\)").expect("Invalid regex"));

#[derive(Debug, Clone)]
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

#[derive(Debug, Clone)]
pub struct VersionedProvideOptions {
  pub share_key: String,
  pub share_scope: ShareScope,
  pub version: ProvideVersion,
  pub eager: bool,
  pub singleton: Option<bool>,
  pub required_version: Option<ConsumeVersion>,
  pub strict_version: Option<bool>,
  pub tree_shaking_mode: Option<String>,
}

impl ProvideOptions {
  fn to_versioned(&self) -> VersionedProvideOptions {
    VersionedProvideOptions {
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

#[plugin]
#[derive(Debug)]
pub struct ProvideSharedPlugin {
  provides: Vec<(String, ProvideOptions)>,
  resolved_provide_map: RwLock<FxHashMap<String, VersionedProvideOptions>>,
  match_provides: RwLock<FxHashMap<String, ProvideOptions>>,
  prefix_match_provides: RwLock<FxHashMap<String, ProvideOptions>>,
  diagnostics: RwLock<Vec<Diagnostic>>,
}

impl ProvideSharedPlugin {
  pub fn new(provides: Vec<(String, ProvideOptions)>) -> Self {
    Self::new_inner(
      provides,
      Default::default(),
      Default::default(),
      Default::default(),
      Default::default(),
    )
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
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
      let expected_key = format!("{parent_name}/{rel_posix}");
      (share_key == expected_key).then(|| parent_version.to_string())
    })
  }

  #[allow(clippy::too_many_arguments)]
  pub async fn provide_shared_module(
    &self,
    key: &str,
    share_key: &str,
    share_scope: &ShareScope,
    version: Option<&ProvideVersion>,
    eager: bool,
    singleton: Option<bool>,
    required_version: Option<ConsumeVersion>,
    strict_version: Option<bool>,
    tree_shaking_mode: Option<String>,
    resource: &str,
    resource_data: &ResourceData,
    mut add_diagnostic: impl FnMut(Diagnostic),
  ) {
    let title = "rspack.ProvideSharedPlugin";
    let error_header = "No version specified and unable to automatically determine one.";
    if let Some(version) = version {
      self.resolved_provide_map.write().await.insert(
        resource.to_string(),
        VersionedProvideOptions {
          share_key: share_key.to_string(),
          share_scope: share_scope.clone(),
          version: version.to_owned(),
          eager,
          singleton,
          strict_version,
          required_version,
          tree_shaking_mode: tree_shaking_mode.clone(),
        },
      );
    } else if let Some(description) = resource_data.description() {
      let version = description
        .json()
        .as_object()
        .and_then(|d| d.get("version"))
        .and_then(|v| v.as_str())
        .map(|v| v.to_string())
        .or_else(|| Self::find_parent_package_version(description.path(), share_key));

      if let Some(version) = version {
        self.resolved_provide_map.write().await.insert(
          resource.to_string(),
          VersionedProvideOptions {
            share_key: share_key.to_string(),
            share_scope: share_scope.clone(),
            version: ProvideVersion::Version(version),
            eager,
            singleton,
            strict_version,
            required_version,
            tree_shaking_mode: tree_shaking_mode.clone(),
          },
        );
      } else {
        add_diagnostic(Diagnostic::warn(
          title.to_string(),
          format!(
            "{error_header} No version in description file (usually package.json). Add version to description file {}, or manually specify version in shared config. shared module {key} -> {resource}",
            description.path().display()
          ),
        ));
      }
    } else {
      add_diagnostic(Diagnostic::warn(
        title.to_string(),
        format!(
          "{error_header} No description file (usually package.json) found. Add description file with name and version, or manually specify version in shared config. shared module {key} -> {resource}"
        ),
      ));
    }
  }

  async fn provide_for_request(
    &self,
    request: &str,
    resource_data: &ResourceData,
    mut add_diagnostic: impl FnMut(Diagnostic),
  ) {
    let resource = resource_data.resource();
    if self
      .resolved_provide_map
      .read()
      .await
      .contains_key(resource)
    {
      return;
    }
    {
      let match_provides = self.match_provides.read().await;
      if let Some(config) = match_provides.get(request) {
        self
          .provide_shared_module(
            request,
            &config.share_key,
            &config.share_scope,
            config.version.as_ref(),
            config.eager,
            config.singleton,
            config.required_version.clone(),
            config.strict_version,
            config.tree_shaking_mode.clone(),
            resource,
            resource_data,
            &mut add_diagnostic,
          )
          .await;
      }
    }
    for (prefix, config) in self.prefix_match_provides.read().await.iter() {
      if let Some(remainder) = request.strip_prefix(prefix.as_str()) {
        self
          .provide_shared_module(
            request,
            &(config.share_key.clone() + remainder),
            &config.share_scope,
            config.version.as_ref(),
            config.eager,
            config.singleton,
            config.required_version.clone(),
            config.strict_version,
            config.tree_shaking_mode.clone(),
            resource,
            resource_data,
            &mut add_diagnostic,
          )
          .await;
      }
    }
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
  resolved_provide_map.clear();
  match_provides.clear();
  prefix_match_provides.clear();
  self.diagnostics.write().await.clear();
  for (request, config) in &self.provides {
    if RELATIVE_REQUEST.is_match(request) || ABSOLUTE_REQUEST.is_match(request) {
      resolved_provide_map.insert(request.clone(), config.to_versioned());
    } else if request.ends_with('/') {
      prefix_match_provides.insert(request.clone(), config.clone());
    } else {
      match_provides.insert(request.clone(), config.clone());
    }
  }
  Ok(())
}

#[plugin_hook(CompilerFinishMake for ProvideSharedPlugin)]
async fn finish_make(&self, compilation: &mut Compilation) -> Result<()> {
  let mut diagnostics = std::mem::take(&mut *self.diagnostics.write().await);
  {
    let artifact = &compilation.build_module_graph_artifact;
    let module_graph = artifact.get_module_graph();
    // Restored modules do not run the factory hook. Replay its effective request
    // against the live resolved edge, not the original dependency or a prior
    // provider configuration.
    for (dependency_id, _) in module_graph.dependencies() {
      if artifact
        .affected_dependencies
        .added()
        .contains(&dependency_id)
        || artifact
          .affected_dependencies
          .updated()
          .contains(&dependency_id)
      {
        continue;
      }
      if let Some(info) = artifact.factorize_info(&dependency_id)
        && info.owner_dep_id() == dependency_id
        && let Some(module) = module_graph.get_module_by_dependency_id(&dependency_id)
        && let Some(module) = module.as_normal_module()
      {
        let issuer = module_graph.get_parent_module(&dependency_id).copied();
        self
          .provide_for_request(
            info.factory_request(),
            module.resource_resolved_data(),
            |mut d| {
              d.module_identifier = issuer;
              diagnostics.push(d);
            },
          )
          .await;
      }
    }
  }
  compilation.extend_diagnostics(diagnostics);
  let entries = self
    .resolved_provide_map
    .read()
    .await
    .iter()
    .map(|(resource, config)| {
      (
        BoxDependency::new(ProvideSharedDependency::new(
          config.share_scope.clone(),
          config.share_key.clone(),
          config.version.clone(),
          resource.clone(),
          config.eager,
          config.singleton,
          config.required_version.clone(),
          config.strict_version,
          config.tree_shaking_mode.clone(),
        )),
        EntryOptions {
          name: None,
          ..Default::default()
        },
      )
    })
    .collect::<Vec<_>>();
  compilation.add_include(entries).await?;
  Ok(())
}

#[plugin_hook(NormalModuleFactoryModule for ProvideSharedPlugin)]
async fn normal_module_factory_module(
  &self,
  data: &mut ModuleFactoryCreateData,
  create_data: &NormalModuleCreateData,
  _module: &mut BoxModule,
) -> Result<()> {
  let mut diagnostics = Vec::new();
  self
    .provide_for_request(&data.request, create_data.resource_resolve_data(), |d| {
      diagnostics.push(d)
    })
    .await;
  for diagnostic in &mut diagnostics {
    diagnostic.module_identifier = data.issuer_identifier;
  }
  if !diagnostics.is_empty() {
    self.diagnostics.write().await.extend(diagnostics);
  }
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
