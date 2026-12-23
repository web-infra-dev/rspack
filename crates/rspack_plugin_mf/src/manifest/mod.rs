#![allow(non_snake_case)]

mod asset;
mod data;
mod options;
mod utils;

use std::cmp::Ordering;

use asset::{
  collect_assets_for_module, collect_assets_from_chunk, collect_usage_files_for_module,
  empty_assets_group, merge_assets_group, module_source_path, normalize_assets_group,
};
use camino::Utf8Path as Path;
use data::{
  BasicStatsMetaData, ManifestExpose, ManifestRemote, ManifestRoot, ManifestShared,
  RemoteEntryMeta, StatsAssetsGroup, StatsExpose, StatsRemote, StatsShared, StatsSharedRequirement,
};
pub use data::{StatsBuildInfo, StatsRoot};
pub use options::{
  EnhancedManifestExposeOption, EnhancedManifestSharedOption,
  EnhancedModuleFederationManifestPluginOptions, ManifestExposeOption, ManifestSharedOption,
  ModuleFederationManifestPluginOptions, RemoteAliasTarget,
};
use rspack_collections::{IdentifierMap, IdentifierSet};
use rspack_core::{
  Compilation, CompilationAsset, CompilationProcessAssets, DependenciesBlock, ModuleIdentifier,
  ModuleType, Plugin, PublicPath,
  rspack_sources::{RawStringSource, SourceExt},
};
use rspack_error::Result;
use rspack_hook::{plugin, plugin_hook};
use rspack_util::fx_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use utils::{
  ExposeIdentity, ExposeInfo, SharedInfo, collect_entry_files, collect_expose_requirements,
  compose_id_with_separator, compose_shared_id, ensure_configured_remotes, ensure_shared_entry,
  filter_assets, is_hot_file, manifest_share_scope, record_shared_usage, strip_ext,
};

use crate::{
  ConsumeSharedModule, ConsumeVersion, ProvideSharedModule, ShareScope, SharedIdentity,
  container::{container_entry_module::ContainerEntryModule, remote_module::RemoteModule},
};

// Keep scope-key formatting out of the inlined sorting algorithms.
#[inline(never)]
fn compare_required_shared(a: &StatsSharedRequirement, b: &StatsSharedRequirement) -> Ordering {
  a.name
    .cmp(&b.name)
    .then_with(|| a.layer.cmp(&b.layer))
    .then_with(|| {
      a.share_scope
        .as_ref()
        .map(ShareScope::identifier_key)
        .cmp(&b.share_scope.as_ref().map(ShareScope::identifier_key))
    })
}

#[inline(never)]
fn compare_shared_rows(a: &StatsShared, b: &StatsShared) -> Ordering {
  a.id
    .cmp(&b.id)
    .then_with(|| a.name.cmp(&b.name))
    .then_with(|| a.version.cmp(&b.version))
    .then_with(|| a.layer.cmp(&b.layer))
    .then_with(|| {
      a.share_scope
        .as_ref()
        .map(ShareScope::identifier_key)
        .cmp(&b.share_scope.as_ref().map(ShareScope::identifier_key))
    })
}

#[plugin]
#[derive(Debug)]
pub struct ModuleFederationManifestPlugin {
  options: EnhancedModuleFederationManifestPluginOptions,
}
impl ModuleFederationManifestPlugin {
  pub fn new(options: ModuleFederationManifestPluginOptions) -> Self {
    Self::new_enhanced(options.into())
  }

  pub fn new_enhanced(options: EnhancedModuleFederationManifestPluginOptions) -> Self {
    Self::new_inner(options)
  }
}
fn remote_entry_type(compilation: &Compilation, container_name: &str) -> String {
  let library = compilation
    .entries
    .get(container_name)
    .and_then(|entry| entry.options.library.as_ref())
    .or(compilation.options.output.library.as_ref());
  manifest_library_type(library.map(|library| library.library_type.as_str()))
}

fn manifest_library_type(library_type: Option<&str>) -> String {
  match library_type {
    Some("modern-module") => "module".to_string(),
    Some("var") | None => "global".to_string(),
    Some(library_type) => library_type.to_string(),
  }
}

fn get_remote_entry_name(compilation: &Compilation, container_name: &str) -> Option<String> {
  let chunk_group_ukey = compilation
    .build_chunk_graph_artifact
    .entrypoints
    .get(container_name)?;
  let chunk_group = compilation
    .build_chunk_graph_artifact
    .chunk_group_by_ukey
    .expect_get(chunk_group_ukey);

  let pick_chunk_file = |chunk_ukey: &rspack_core::ChunkUkey| -> Option<String> {
    let chunk = compilation
      .build_chunk_graph_artifact
      .chunk_by_ukey
      .expect_get(chunk_ukey);
    chunk
      .files()
      .iter()
      .find(|file| !file.ends_with(".css") && !is_hot_file(file))
      .cloned()
  };

  // Prefer the actual entry chunk if it exists.
  let entry_chunk_file = {
    let entry_chunk_key = chunk_group.get_entrypoint_chunk();
    pick_chunk_file(&entry_chunk_key)
  };
  if entry_chunk_file.is_some() {
    return entry_chunk_file;
  }

  // Fallback to the runtime chunk (some configurations emit the entry file there).
  let runtime_chunk_file = {
    let runtime_chunk_key =
      chunk_group.get_runtime_chunk(&compilation.build_chunk_graph_artifact.chunk_group_by_ukey);
    pick_chunk_file(&runtime_chunk_key)
  };
  if runtime_chunk_file.is_some() {
    return runtime_chunk_file;
  }

  // Finally, search every chunk in the group.
  for chunk_key in chunk_group.chunks.iter() {
    if let Some(file) = pick_chunk_file(chunk_key) {
      return Some(file);
    }
  }
  None
}
fn push_unique(candidates: &mut Vec<String>, candidate: String) {
  if !candidate.is_empty() && !candidates.contains(&candidate) {
    candidates.push(candidate);
  }
}

fn normalize_expose_name_part(value: &str) -> String {
  value
    .chars()
    .map(|c| {
      if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
        c
      } else {
        '_'
      }
    })
    .collect()
}

fn push_expose_chunk_name_candidates(candidates: &mut Vec<String>, value: &str) {
  let value = value.trim_start_matches("./").trim_matches('/');
  if value.is_empty() {
    return;
  }

  let normalized = normalize_expose_name_part(value);
  for part in [value, normalized.as_str()] {
    for prefix in ["__federation_expose_", "_federation_expose_"] {
      push_unique(candidates, format!("{prefix}{part}"));
    }
  }
}

fn expose_chunk_name_candidates(
  expose_key: &str,
  expose_name: &str,
  import: &str,
  configured_name: Option<&str>,
) -> Vec<String> {
  let mut candidates = Vec::new();

  if let Some(name) = configured_name.filter(|name| !name.is_empty()) {
    push_unique(&mut candidates, name.to_string());
  }

  push_expose_chunk_name_candidates(&mut candidates, expose_name);
  push_expose_chunk_name_candidates(&mut candidates, expose_key);

  if let Some(file_stem) = Path::new(import).file_stem() {
    push_expose_chunk_name_candidates(&mut candidates, file_stem);
  }

  candidates
}

#[plugin_hook(CompilationProcessAssets for ModuleFederationManifestPlugin, stage = 0)]
async fn process_assets(&self, compilation: &mut Compilation) -> Result<()> {
  // Prepare entrypoint names
  let entry_point_names: HashSet<String> = compilation
    .build_chunk_graph_artifact
    .entrypoints
    .keys()
    .cloned()
    .collect();

  // Build metaData
  let container_name = self
    .options
    .name
    .clone()
    .filter(|s| !s.is_empty())
    .unwrap_or_else(|| compilation.options.output.unique_name.clone());

  let entry_files = collect_entry_files(compilation, &container_name);
  let global_name = self
    .options
    .global_name
    .clone()
    .filter(|s| !s.is_empty())
    .or_else(|| {
      compilation
        .options
        .output
        .library
        .as_ref()
        .and_then(|l| match &l.name {
          Some(rspack_core::LibraryName::NonUmdObject(
            rspack_core::LibraryNonUmdObject::String(s),
          )) => Some(s.clone()),
          _ => None,
        })
    })
    .unwrap_or_else(|| container_name.clone());
  let entry_name = get_remote_entry_name(compilation, &container_name).unwrap_or_default();
  let public_path = match &compilation.options.output.public_path {
    PublicPath::Auto => Some("auto".to_string()),
    PublicPath::Filename(f) => Some(PublicPath::render_filename(compilation, f).await),
  };
  let meta = BasicStatsMetaData {
    name: container_name.clone(),
    globalName: global_name,
    build_info: self.options.build_info.clone(),
    publicPath: public_path,
    remoteEntry: RemoteEntryMeta {
      name: entry_name.clone(),
      path: String::new(),
      r#type: remote_entry_type(compilation, &container_name),
    },
    r#type: None,
  };
  emit_manifest_assets(
    &self.options,
    compilation,
    meta,
    &container_name,
    &entry_point_names,
    &entry_files,
  )
}

// Keep synchronous manifest work out of duplicated async state-machine bodies.
#[inline(never)]
fn emit_manifest_assets(
  options: &EnhancedModuleFederationManifestPluginOptions,
  compilation: &mut Compilation,
  meta: BasicStatsMetaData,
  container_name: &str,
  entry_point_names: &HashSet<String>,
  entry_files: &HashSet<String>,
) -> Result<()> {
  let (mut exposes, mut shared, remote_list) = if options.disable_assets_analyze {
    let exposes = options
      .exposes
      .iter()
      .map(|expose| {
        let expose_name = expose.path.trim_start_matches("./").to_string();
        StatsExpose {
          path: expose.path.clone(),
          file: String::new(),
          id: compose_id_with_separator(container_name, &expose_name),
          name: expose_name,
          layer: expose.layer.clone(),
          requires: Vec::new(),
          required_shared: Vec::new(),
          assets: StatsAssetsGroup::default(),
        }
      })
      .collect::<Vec<_>>();
    // An identity may have several explicit provider versions. Unknown consumer
    // versions can coalesce only when there is one known version for that identity.
    let mut versions_by_identity: HashMap<SharedIdentity, HashSet<String>> = HashMap::default();
    for shared in &options.shared {
      if let Some(version) = &shared.version {
        versions_by_identity
          .entry(SharedIdentity::new(
            &shared.share_scope,
            &shared.name,
            shared.layer.as_deref(),
          ))
          .or_default()
          .insert(version.clone());
      }
    }
    let mut shared_map: HashMap<(SharedIdentity, String), StatsShared> = HashMap::default();
    for shared in &options.shared {
      let identity =
        SharedIdentity::new(&shared.share_scope, &shared.name, shared.layer.as_deref());
      let version = shared.version.clone().unwrap_or_else(|| {
        versions_by_identity
          .get(&identity)
          .filter(|versions| versions.len() == 1)
          .and_then(|versions| versions.iter().next())
          .cloned()
          .unwrap_or_default()
      });
      shared_map
        .entry((identity, version))
        .or_insert_with_key(|(identity, version)| StatsShared {
          id: compose_shared_id(container_name, identity),
          name: shared.name.clone(),
          version: version.clone(),
          requiredVersion: shared.required_version.clone(),
          layer: shared.layer.clone(),
          share_scope: manifest_share_scope(identity),
          // default singleton to true when not provided by user
          singleton: shared.singleton.or(Some(true)),
          assets: StatsAssetsGroup::default(),
          usedIn: Vec::new(),
          usedExports: Vec::new(),
        });
    }
    let shared = shared_map.into_values().collect::<Vec<_>>();
    let remote_list = options
      .remote_alias_map
      .iter()
      .map(|(alias, target)| {
        let remote_container_name = if target.name.is_empty() {
          alias.clone()
        } else {
          target.name.clone()
        };
        StatsRemote {
          alias: alias.clone(),
          consumingFederationContainerName: container_name.to_owned(),
          federationContainerName: remote_container_name.clone(),
          moduleName: remote_container_name,
          entry: target.entry.clone(),
          usedIn: vec!["UNKNOWN".to_string()],
        }
      })
      .collect::<Vec<_>>();
    (exposes, shared, remote_list)
  } else {
    let module_graph = compilation.get_module_graph();
    let should_collect_module = |module_id: &ModuleIdentifier| -> bool {
      module_graph
        .module_by_identifier(module_id)
        .is_some_and(|module| {
          !matches!(
            module.module_type(),
            ModuleType::ProvideShared | ModuleType::ConsumeShared | ModuleType::Runtime
          )
        })
    };

    let mut exposes_map: HashMap<ExposeIdentity, ExposeInfo> = HashMap::default();
    let mut expose_identities_by_module: IdentifierMap<Vec<ExposeIdentity>> = Default::default();
    let mut expose_module_paths: IdentifierMap<String> = Default::default();
    let mut shared_map: HashMap<SharedIdentity, SharedInfo> = HashMap::default();
    let mut shared_usage_links: Vec<(SharedIdentity, ModuleIdentifier)> = Vec::new();
    let mut module_ids_by_name: HashMap<String, ModuleIdentifier> = HashMap::default();
    let mut remote_module_ids: Vec<ModuleIdentifier> = Vec::new();
    let mut container_entry_module: Option<ModuleIdentifier> = None;
    let find_shared_option = |identity: &SharedIdentity| {
      options
        .shared
        .iter()
        .find(|s| {
          s.name == identity.share_key
            && s.share_scope == identity.share_scope
            && s.layer == identity.layer
        })
        .or_else(|| {
          options.shared.iter().find(|s| {
            s.name == identity.share_key
              && s.share_scope == identity.share_scope
              && s.layer.is_none()
          })
        })
    };
    for (_, module) in module_graph.modules() {
      let module_identifier = module.identifier();
      if let Some(path) = module_source_path(module, compilation) {
        let stripped = strip_ext(&path);
        if !stripped.is_empty() {
          module_ids_by_name
            .entry(stripped.clone())
            .or_insert(module_identifier);
          if !stripped.starts_with("./") {
            module_ids_by_name
              .entry(format!("./{stripped}"))
              .or_insert(module_identifier);
          }
          if let Some(file_name) = Path::new(&stripped).file_name() {
            module_ids_by_name
              .entry(file_name.to_string())
              .or_insert(module_identifier);
            let file_base = strip_ext(file_name);
            if !file_base.is_empty() {
              module_ids_by_name
                .entry(file_base)
                .or_insert(module_identifier);
            }
          }
        }
      }

      if let Some(container_entry) = module
        .as_ref()
        .as_any()
        .downcast_ref::<ContainerEntryModule>()
      {
        container_entry_module = Some(module_identifier);
        let blocks = module.get_blocks();
        for (index, (expose_key, options)) in container_entry.exposes().iter().enumerate() {
          let expose_name = expose_key.trim_start_matches("./").to_string();
          let Some(import) = options.import.iter().find(|request| !request.is_empty()) else {
            continue;
          };
          let id_comp = compose_id_with_separator(container_name, &expose_name);
          let expose_file_key = strip_ext(import);
          let expose_layer = options.layer.clone();
          let expose_identity = ExposeIdentity::new(expose_key, expose_layer.as_deref());
          let expose_block = blocks
            .get(index)
            .and_then(|block_id| module_graph.block_by_id(block_id));
          for (import_index, import) in options.import.iter().enumerate() {
            if import.is_empty() {
              continue;
            }
            let imported_module = expose_block
              .and_then(|block| block.get_dependency_ids().nth(import_index))
              .and_then(|dependency_id| {
                module_graph
                  .module_identifier_by_dependency_id(dependency_id)
                  .and_then(|module_id| module_graph.module_by_identifier(module_id))
              });
            let Some(imported_module) = imported_module else {
              continue;
            };
            let module_id = imported_module.identifier();
            if let Some(path) = module_source_path(imported_module, compilation) {
              expose_module_paths.insert(module_id, path);
            }
            let expose_identities = expose_identities_by_module.entry(module_id).or_default();
            if !expose_identities.contains(&expose_identity) {
              expose_identities.push(expose_identity.clone());
            }
          }
          let expose = exposes_map.entry(expose_identity).or_insert(ExposeInfo {
            stats: StatsExpose {
              path: expose_key.clone(),
              file: expose_block
                .and_then(|block| block.get_dependency_ids().next())
                .and_then(|dependency_id| {
                  module_graph.module_identifier_by_dependency_id(dependency_id)
                })
                .and_then(|module_id| module_graph.module_by_identifier(module_id))
                .and_then(|module| module_source_path(module, compilation))
                .unwrap_or_default(),
              id: id_comp,
              name: expose_name.clone(),
              layer: expose_layer,
              requires: Vec::new(),
              required_shared: Vec::new(),
              assets: StatsAssetsGroup::default(),
            },
            import: String::new(),
            chunk: None,
            fallback_chunk: None,
          });
          expose.import = expose_file_key;

          if let Some(block_id) = blocks.get(index)
            && let Some(chunk_group) = compilation
              .build_chunk_graph_artifact
              .chunk_graph
              .get_block_chunk_group(
                block_id,
                &compilation.build_chunk_graph_artifact.chunk_group_by_ukey,
              )
          {
            let candidates = expose_chunk_name_candidates(
              expose_key,
              &expose_name,
              import,
              options.name.as_deref(),
            );
            if let Some(chunk_key) = candidates
              .iter()
              .find_map(|name| {
                compilation
                  .build_chunk_graph_artifact
                  .named_chunks
                  .get(name)
              })
              .filter(|chunk_key| chunk_group.chunks.contains(chunk_key))
              .or_else(|| {
                chunk_group.chunks.iter().find(|chunk_key| {
                  compilation
                    .build_chunk_graph_artifact
                    .chunk_by_ukey
                    .get(chunk_key)
                    .and_then(|chunk| chunk.name())
                    .is_some_and(|name| candidates.iter().any(|candidate| candidate == name))
                })
              })
            {
              expose.chunk = Some(*chunk_key);
            }

            if let Some(chunk_key) = chunk_group.chunks.iter().find(|chunk_key| {
              compilation
                .build_chunk_graph_artifact
                .chunk_by_ukey
                .get(chunk_key)
                .and_then(|chunk| chunk.name())
                .is_some()
            }) {
              expose.fallback_chunk = Some(*chunk_key);
            }
          }
        }
        continue;
      }

      let module_type = module.module_type();

      if matches!(module_type, ModuleType::Remote) {
        remote_module_ids.push(module_identifier);
      }

      if let Some(provide) = module.as_any().downcast_ref::<ProvideSharedModule>() {
        let identity = provide.shared_identity();
        let shared = ensure_shared_entry(&mut shared_map, &identity, container_name);
        let entry = &mut shared.stats;
        if entry.version.is_empty() {
          entry.version = provide.manifest_version().to_owned();
        }
        entry.singleton = Some(provide.singleton().unwrap_or(true));
        // overlay user-configured shared version options
        if let Some(opt) = find_shared_option(&identity) {
          if entry.requiredVersion.is_none() {
            entry.requiredVersion = opt.required_version.clone();
          }
          if let Some(cfg_ver) = opt.version.clone().filter(|_| entry.version.is_empty()) {
            entry.version = cfg_ver;
          }
        }
        let targets = &mut shared.module_ids;
        for connection in module_graph.get_outgoing_connections(&module_identifier) {
          let referenced = *connection.module_identifier();
          if should_collect_module(&referenced) {
            targets.insert(referenced);
          }
          let resolved = connection.resolved_module;
          if should_collect_module(&resolved) {
            targets.insert(resolved);
          }
        }
        record_shared_usage(
          &mut shared_usage_links,
          &identity,
          &module_identifier,
          module_graph,
        );
        continue;
      }

      if let Some(consume) = module.as_any().downcast_ref::<ConsumeSharedModule>() {
        let identity = consume.shared_identity();
        let required = match consume.required_version() {
          Some(ConsumeVersion::Version(version)) => {
            let version = version.trim();
            (!version.is_empty() && version != "*").then(|| version.to_owned())
          }
          Some(ConsumeVersion::False) | None => None,
        };
        let mut target_ids: IdentifierSet = IdentifierSet::default();
        for connection in module_graph.get_outgoing_connections(&module_identifier) {
          let module_id = *connection.module_identifier();
          if should_collect_module(&module_id) {
            target_ids.insert(module_id);
          }
          let resolved = connection.resolved_module;
          if should_collect_module(&resolved) {
            target_ids.insert(resolved);
          }
        }
        let shared = ensure_shared_entry(&mut shared_map, &identity, container_name);
        shared.module_ids.extend(target_ids);
        let entry = &mut shared.stats;
        if entry.requiredVersion.is_none() && required.is_some() {
          entry.requiredVersion = required;
        }
        // overlay user-configured shared options
        if let Some(opt) = find_shared_option(&identity) {
          if let Some(singleton) = opt.singleton {
            entry.singleton = Some(singleton);
          }
          if entry.requiredVersion.is_none() {
            entry.requiredVersion = opt.required_version.clone();
          }
          if let Some(cfg_ver) = opt.version.clone().filter(|_| entry.version.is_empty()) {
            entry.version = cfg_ver;
          }
        }
        record_shared_usage(
          &mut shared_usage_links,
          &identity,
          &module_identifier,
          module_graph,
        );
        // Read the original configuration so an omitted singleton retains the manifest default.
        let configured_identity = SharedIdentity::new(
          &identity.share_scope,
          consume.configured_share_key(),
          identity.layer.as_deref(),
        );
        let singleton = find_shared_option(&configured_identity)
          .and_then(|s| s.singleton)
          .unwrap_or(true);
        shared.consumed_singleton = Some(singleton);
      }
    }

    collect_expose_requirements(
      &mut shared_map,
      &mut exposes_map,
      shared_usage_links,
      &expose_identities_by_module,
      &expose_module_paths,
      module_graph,
    );
    let chunk_graph = &compilation.build_chunk_graph_artifact.chunk_graph;
    let mut shared_asset_files: HashSet<String> = HashSet::default();
    for shared in shared_map.values_mut() {
      let mut chunk_ids = HashSet::default();
      for module_id in std::mem::take(&mut shared.module_ids) {
        for chunk_ukey in chunk_graph.get_module_chunks(module_id).iter() {
          chunk_ids.insert(*chunk_ukey);
          let chunk = compilation
            .build_chunk_graph_artifact
            .chunk_by_ukey
            .expect_get(chunk_ukey);
          for group_ukey in chunk.groups() {
            let group = compilation
              .build_chunk_graph_artifact
              .chunk_group_by_ukey
              .expect_get(group_ukey);
            if let Some(name) = group.name()
              && !entry_point_names.contains(name)
            {
              for extra_chunk in group.chunks.iter() {
                chunk_ids.insert(*extra_chunk);
              }
            }
          }
        }
      }

      let mut assets = empty_assets_group();
      for chunk_ukey in chunk_ids {
        let chunk_assets = collect_assets_from_chunk(compilation, &chunk_ukey, entry_point_names);
        assets.js.sync.extend(chunk_assets.js.sync);
        assets.css.sync.extend(chunk_assets.css.sync);
      }
      normalize_assets_group(&mut assets);
      assets.js.r#async.clear();
      assets.css.r#async.clear();
      shared_asset_files.extend(assets.js.sync.iter().cloned());
      shared_asset_files.extend(assets.css.sync.iter().cloned());
      shared.stats.assets = assets;
    }

    for expose in exposes_map.values_mut() {
      let expose_file_key = &expose.import;
      let chunk_keys = expose
        .chunk
        .as_ref()
        .or_else(|| {
          compilation
            .build_chunk_graph_artifact
            .named_chunks
            .get(expose_file_key)
        })
        .map(|chunk_key| vec![*chunk_key])
        .or_else(|| {
          module_ids_by_name
            .get(expose_file_key)
            .and_then(|module_id| {
              let chunks = chunk_graph.get_module_chunks(*module_id);
              (!chunks.is_empty()).then(|| chunks.iter().copied().collect())
            })
        })
        .or_else(|| expose.fallback_chunk.map(|chunk_key| vec![chunk_key]))
        .unwrap_or_default();

      let mut assets = empty_assets_group();
      for chunk_key in chunk_keys {
        let chunk = compilation
          .build_chunk_graph_artifact
          .chunk_by_ukey
          .expect_get(&chunk_key);
        // A provided module can also be imported locally into an expose chunk.
        // Protect the same chunks used to collect assets, including unnamed ones.
        for file in chunk.files() {
          shared_asset_files.remove(file);
        }
        merge_assets_group(
          &mut assets,
          collect_assets_from_chunk(compilation, &chunk_key, entry_files),
        );
      }
      expose.stats.assets = assets;
    }

    // Finish protecting every expose before filtering assets shared between them.
    for expose in exposes_map.values_mut() {
      filter_assets(
        &mut expose.stats.assets,
        entry_files,
        &shared_asset_files,
        true,
      );
      normalize_assets_group(&mut expose.stats.assets);
    }

    if let Some(module_id) = container_entry_module
      && let Some(mut entry_assets) =
        collect_assets_for_module(compilation, &module_id, entry_files)
    {
      entry_assets
        .js
        .sync
        .retain(|asset| !shared_asset_files.contains(asset));
      entry_assets
        .css
        .sync
        .retain(|asset| !shared_asset_files.contains(asset));

      // Remove main entry files from assets
      filter_assets(&mut entry_assets, entry_files, &shared_asset_files, false);

      normalize_assets_group(&mut entry_assets);
      for expose in exposes_map.values_mut() {
        let expose = &mut expose.stats;
        let is_empty = expose.assets.js.sync.is_empty()
          && expose.assets.js.r#async.is_empty()
          && expose.assets.css.sync.is_empty()
          && expose.assets.css.r#async.is_empty();
        if is_empty {
          expose.assets = entry_assets.clone();
        }
      }
    }

    let module_graph = compilation.get_module_graph();
    let mut remote_list = Vec::new();
    for module_id in remote_module_ids {
      let Some(module) = compilation.module_by_identifier(&module_id) else {
        continue;
      };
      let Some(remote_module) = module.as_ref().as_any().downcast_ref::<RemoteModule>() else {
        continue;
      };
      let alias = remote_module.remote_key.clone();
      let module_name = {
        let trimmed = remote_module.internal_request.trim_start_matches("./");
        if trimmed.is_empty() {
          remote_module.internal_request.clone()
        } else {
          trimmed.to_string()
        }
      };
      let (entry, federation_container_name) =
        if let Some(target) = options.remote_alias_map.get(&alias) {
          let remote_container_name = if target.name.is_empty() {
            alias.clone()
          } else {
            target.name.clone()
          };
          (
            target.entry.clone().filter(|entry| !entry.is_empty()),
            remote_container_name,
          )
        } else {
          (None, alias.clone())
        };
      let used_in =
        collect_usage_files_for_module(compilation, module_graph, &module_id, entry_point_names)
          // keep only the file path, drop aggregated suffix like " + 1 modules"
          .into_iter()
          .map(|s| {
            if let Some((before, _)) = s.split_once(" + ") {
              before.to_string()
            } else {
              s
            }
          })
          .collect();
      remote_list.push(StatsRemote {
        alias,
        consumingFederationContainerName: container_name.to_owned(),
        federationContainerName: federation_container_name,
        moduleName: module_name,
        entry,
        usedIn: used_in,
      });
    }

    let exposes = exposes_map
      .into_values()
      .map(|expose| {
        let mut expose = expose.stats;
        expose.requires.sort_unstable();
        expose
          .required_shared
          .sort_unstable_by(compare_required_shared);
        expose
      })
      .collect::<Vec<_>>();
    let shared = shared_map
      .into_values()
      .map(|shared| {
        let mut v = shared.stats;
        // Consumer options take precedence regardless of module traversal order.
        if let Some(singleton) = shared.consumed_singleton {
          v.singleton = Some(singleton);
        }
        v.usedIn.sort_unstable();
        v.usedIn.dedup();
        v
      })
      .collect::<Vec<_>>();
    (exposes, shared, remote_list)
  };
  let mut scoped_identities = HashSet::default();
  let mut default_rows = Vec::new();
  for entry in &mut shared {
    if entry.share_scope.is_some() {
      scoped_identities.insert((&entry.name, &entry.version, &entry.layer));
    } else {
      default_rows.push(entry);
    }
  }
  for entry in default_rows {
    if scoped_identities.contains(&(&entry.name, &entry.version, &entry.layer)) {
      entry.share_scope = Some(ShareScope::Single("default".to_string()));
    }
  }
  exposes.sort_by(|a, b| a.id.cmp(&b.id).then_with(|| a.layer.cmp(&b.layer)));
  shared.sort_unstable_by(compare_shared_rows);
  // Ensure all configured remotes exist in stats, add missing with defaults
  let mut remote_list = remote_list;
  ensure_configured_remotes(&mut remote_list, &options.remote_alias_map, container_name);

  let stats_root = StatsRoot {
    id: container_name.to_owned(),
    name: container_name.to_owned(),
    metaData: meta,
    shared,
    remotes: remote_list,
    exposes,
  };
  // emit stats
  let stats_json = serde_json::to_string_pretty(&stats_root).expect("serialize stats");
  compilation.emit_asset(
    options.stats_file_name.clone(),
    CompilationAsset::new(
      Some(RawStringSource::from(stats_json).boxed()),
      Default::default(),
    ),
  );
  // Stats have been serialized, so the manifest can reuse their owned data.
  let mut manifest_meta = stats_root.metaData;
  if let Some(build_info) = &mut manifest_meta.build_info {
    build_info.target = None;
    build_info.plugins = None;
  }
  let manifest = ManifestRoot {
    id: stats_root.id,
    name: stats_root.name,
    metaData: manifest_meta,
    exposes: stats_root
      .exposes
      .into_iter()
      .map(|e| ManifestExpose {
        id: e.id,
        name: e.name,
        path: e.path,
        layer: e.layer,
        required_shared: e.required_shared,
        assets: e.assets,
      })
      .collect(),
    shared: stats_root
      .shared
      .into_iter()
      .map(|s| {
        let used_exports = s.usedExports;
        ManifestShared {
          id: s.id,
          name: s.name,
          version: s.version,
          requiredVersion: s.requiredVersion,
          layer: s.layer,
          share_scope: s.share_scope,
          singleton: s.singleton,
          referenceExports: used_exports.clone(),
          usedExports: used_exports,
          assets: s.assets,
        }
      })
      .collect(),
    remotes: stats_root
      .remotes
      .into_iter()
      .map(|r| ManifestRemote {
        federationContainerName: r.federationContainerName,
        moduleName: r.moduleName,
        alias: r.alias,
        entry: r.entry,
      })
      .collect(),
  };
  let manifest_json: String = serde_json::to_string_pretty(&manifest).expect("serialize manifest");
  compilation.emit_asset(
    options.manifest_file_name.clone(),
    CompilationAsset::new(
      Some(RawStringSource::from(manifest_json).boxed()),
      Default::default(),
    ),
  );
  Ok(())
}
impl Plugin for ModuleFederationManifestPlugin {
  fn name(&self) -> &'static str {
    "rspack.ModuleFederationManifestPlugin"
  }
  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    // Align with webpack's stage: PROCESS_ASSETS_STAGE_OPTIMIZE_TRANSFER
    ctx
      .compilation_hooks
      .process_assets
      .tap(process_assets::new(self));
    Ok(())
  }
}

#[cfg(test)]
mod tests {
  use super::manifest_library_type;

  #[test]
  fn modern_module_is_reported_as_module() {
    assert_eq!(manifest_library_type(Some("modern-module")), "module");
  }

  #[test]
  fn var_and_missing_library_are_reported_as_global() {
    assert_eq!(manifest_library_type(Some("var")), "global");
    assert_eq!(manifest_library_type(None), "global");
  }

  #[test]
  fn other_library_types_are_passed_through() {
    assert_eq!(
      manifest_library_type(Some("commonjs-module")),
      "commonjs-module"
    );
  }
}
