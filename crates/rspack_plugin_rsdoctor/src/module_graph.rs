use std::sync::{Arc, atomic::AtomicI32};

use rayon::iter::{IntoParallelRefIterator, ParallelBridge, ParallelIterator};
use rspack_collections::{IdentifierMap, IdentifierSet};
use rspack_core::{
  ChunkGraph, Compilation, ConcatenatedModule, Context, Dependency, DependencyId, DependencyType,
  ExportInfoData, ExportMode, ExportProvided, ExportsInfoArtifact, Module, ModuleGraph,
  ModuleGraphCacheArtifact, ModuleIdsArtifact, ModuleRef, ModuleType, NormalModule,
  OptimizationBailoutItem, ReferencedExportPath, SideEffectsStateArtifact, UsageState,
  UsedByExports, UsedByExportsCondition, collect_referenced_export_items,
  rspack_sources::MapOptions,
};
use rspack_intern::Atom;
use rspack_paths::Utf8PathBuf;
use rspack_plugin_javascript::{
  dependency::{ESMExportImportedSpecifierDependency, ESMImportSpecifierDependency, URLDependency},
  has_impure_deferred_pure_checks,
};
use rspack_plugin_json::create_object_for_exports_info;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use crate::{
  ChunkUkey, ModuleKind, ModuleUkey, RsdoctorConnectionsOnlyImport,
  RsdoctorConnectionsOnlyImportConnection, RsdoctorDependency, RsdoctorExportUsageDependency,
  RsdoctorExportUsageEdge, RsdoctorJsonModuleSizes, RsdoctorModule, RsdoctorModuleId,
  RsdoctorModuleOriginalSource, RsdoctorSideEffectLocation,
};

type ExportUsageExport = Option<ReferencedExportPath>;
type ExportUsageExports = Vec<ExportUsageExport>;
type DependencyExportUsage = Vec<(ExportUsageExport, ExportUsageExport)>;

pub fn collect_json_module_sizes(
  modules: &IdentifierMap<&ModuleRef>,
  exports_info_artifact: &ExportsInfoArtifact,
) -> RsdoctorJsonModuleSizes {
  let mut json_sizes: RsdoctorJsonModuleSizes = RsdoctorJsonModuleSizes::default();

  for (module_id, module) in modules.iter() {
    if module.module_type() != &ModuleType::Json {
      continue;
    }

    let build_info = module.build_info();
    let Some(json_data) = build_info.json_data.as_ref() else {
      continue;
    };

    let exports_info = exports_info_artifact.get_exports_info_data(module_id);

    let final_json =
      create_object_for_exports_info(json_data, exports_info, None, exports_info_artifact);
    let json_str = final_json.dump();
    let size = ("module.exports = ".len() + json_str.len()) as i32;
    json_sizes.insert(module_id.to_string(), size);
  }

  json_sizes
}

pub fn collect_modules(
  modules: &IdentifierMap<&ModuleRef>,
  module_graph: &ModuleGraph,
  chunk_graph: &ChunkGraph,
  context: &Context,
) -> IdentifierMap<RsdoctorModule> {
  let module_ukey_counter: Arc<AtomicI32> = Arc::new(AtomicI32::new(0));

  modules
    .par_iter()
    .map(|(module_id, module)| {
      let ukey = module_ukey_counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
      let depth = module_graph.get_depth(module_id);
      let side_effects_locations = module_graph
        .get_optimization_bailout(module_id)
        .iter()
        .filter_map(|item| match item {
          OptimizationBailoutItem::SideEffects { node_type, loc, .. } => {
            let request = module.downcast_ref::<NormalModule>().map_or_else(
              || module.identifier().to_string(),
              |normal| normal.request().to_string(),
            );
            Some(RsdoctorSideEffectLocation {
              location: loc.to_string(),
              node_type: node_type.to_string(),
              module: ukey,
              request,
            })
          }
          _ => None,
        })
        .collect();
      let path = if let Some(module) = module.downcast_ref::<NormalModule>() {
        module.resource_resolved_data().resource().to_owned()
      } else if let Some(module) = module.downcast_ref::<ConcatenatedModule>() {
        let root = module.get_root();
        if let Some(module) = module_graph
          .module_by_identifier(&root)
          .and_then(|m| m.downcast_ref::<NormalModule>())
        {
          module.resource_resolved_data().resource().to_owned()
        } else {
          root.to_string()
        }
      } else {
        module.readable_identifier(context).to_string()
      };
      let is_concatenated = module.is::<ConcatenatedModule>();
      let chunks = chunk_graph
        .try_get_module_chunks(module_id)
        .map_or_default(|chunks| {
          chunks
            .iter()
            .map(|i| i.as_u32() as ChunkUkey)
            .collect::<HashSet<_>>()
        });

      (
        module_id.to_owned(),
        RsdoctorModule {
          ukey,
          identifier: module.identifier(),
          path,
          is_entry: depth.is_some_and(|d| d == 0),
          kind: if is_concatenated {
            ModuleKind::Concatenated
          } else {
            ModuleKind::Normal
          },
          layer: module.get_layer().cloned(),
          dependencies: HashSet::default(),
          imported: HashSet::default(),
          modules: HashSet::default(),
          belong_modules: HashSet::default(),
          chunks,
          issuer_path: None,
          bailout_reason: HashSet::default(),
          side_effects: None,
          side_effects_locations,
          exports_type: module.build_meta().exports_type(),
        },
      )
    })
    .collect::<IdentifierMap<_>>()
}

pub fn collect_concatenated_modules(
  modules: &IdentifierMap<&ModuleRef>,
) -> (IdentifierMap<IdentifierSet>, IdentifierMap<IdentifierSet>) {
  let children_map = modules
    .par_iter()
    .filter_map(|(module_id, module)| {
      let concatenated_module = module.downcast_ref::<ConcatenatedModule>()?;
      Some((
        module_id.to_owned(),
        concatenated_module
          .get_modules()
          .iter()
          .map(|m| m.id)
          .collect::<IdentifierSet>(),
      ))
    })
    .collect::<IdentifierMap<_>>();

  let parent_map = children_map
    .iter()
    .flat_map(|(parent, children)| {
      children
        .iter()
        .map(|child| (*child, *parent))
        .collect::<HashSet<_>>()
    })
    .fold(
      IdentifierMap::default(),
      |mut acc: IdentifierMap<IdentifierSet>, (child, parent)| {
        acc.entry(child).or_default().insert(parent);
        acc
      },
    );

  (children_map, parent_map)
}

pub fn collect_module_original_sources(
  modules: &IdentifierMap<&ModuleRef>,
  module_ukeys: &IdentifierMap<ModuleUkey>,
  module_graph: &ModuleGraph,
  compilation: &Compilation,
) -> Vec<RsdoctorModuleOriginalSource> {
  let ifs = compilation.input_filesystem.clone();

  modules
    .par_iter()
    .filter_map(|(module_id, module)| {
      let module = if let Some(module) = module.downcast_ref::<ConcatenatedModule>() {
        module_graph
          .module_by_identifier(&module.get_root())?
          .downcast_ref::<NormalModule>()?
      } else {
        module.downcast_ref::<NormalModule>()?
      };
      let resource = module.resource_resolved_data().resource().to_owned();
      let module_ukey = module_ukeys.get(module_id)?;
      let source = module
        .build_result()
        .source
        .as_ref()
        .and_then(|s| s.map(&MapOptions::default()))
        .and_then(|s| {
          let idx = s.sources().iter().position(|s| s.eq(&resource))?;
          let source = s.get_source_content(idx)?;
          Some(RsdoctorModuleOriginalSource {
            module: *module_ukey,
            source: source.to_string(),
            size: source.len() as i32,
          })
        })
        .or_else(|| {
          let resource = Utf8PathBuf::from(resource);
          let buffer = ifs.read_sync(&resource).ok()?;
          let content = String::from_utf8(buffer).ok()?;
          Some(RsdoctorModuleOriginalSource {
            module: *module_ukey,
            size: content.len() as i32,
            source: content,
          })
        })?;

      let mut source = source;

      let map = compilation.code_generation_results.inner();
      let module_identifier = module.identifier();
      let code_gen_key = if map.contains_key(&module_identifier) {
        &module_identifier
      } else {
        module_id
      };

      if let Some(entry) = map.get(code_gen_key)
        && let Some(res) = entry.values().next()
      {
        source.size = res.sources().values().map(|s| s.size() as i32).sum();
      }

      Some(source)
    })
    .collect::<Vec<_>>()
}

pub struct ModuleConnections {
  pub dependencies: IdentifierMap<(DependencyId, RsdoctorDependency)>,
  pub imports: Vec<(ModuleUkey, RsdoctorConnectionsOnlyImportConnection)>,
}

pub fn collect_module_connections(
  modules: &IdentifierMap<&ModuleRef>,
  module_ukeys: &IdentifierMap<ModuleUkey>,
  module_graph: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  side_effects_state_artifact: &SideEffectsStateArtifact,
  exports_info_artifact: &ExportsInfoArtifact,
) -> IdentifierMap<ModuleConnections> {
  let dependency_ukey_counter = AtomicI32::new(0);
  modules
    .par_iter()
    .filter_map(|(module_id, _)| {
      let &module = module_ukeys.get(module_id)?;
      let mut dependencies = IdentifierMap::default();
      let mut imports = Vec::new();
      for conn in module_graph.get_outgoing_connections(module_id) {
        let dep = module_graph.dependency_by_id(&conn.dependency_id);
        let module_dep = dep.as_module_dependency();
        // Dependencies use the primary target and deduplicate by module. The
        // single-import view must still see every resolved connection.
        if let Some(dep) = module_dep
          && !matches!(
            dep.dependency_type(),
            DependencyType::CjsSelfReference
              | DependencyType::EsmExportImportedSpecifier
              | DependencyType::EsmImportSpecifier
          )
          && let Some(target) = module_graph.module_identifier_by_dependency_id(&conn.dependency_id)
          && let Some(&dependency) = module_ukeys.get(target)
        {
          dependencies.insert(
            *target,
            (
              conn.dependency_id,
              RsdoctorDependency {
                ukey: dependency_ukey_counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                kind: *dep.dependency_type(),
                request: dep.user_request().into(),
                module,
                dependency,
              },
            ),
          );
        }
        if let Some(&resolved) = module_ukeys.get(&conn.resolved_module) {
          imports.push((
            resolved,
            RsdoctorConnectionsOnlyImportConnection {
              origin_module: conn
                .original_module_identifier
                .as_ref()
                .and_then(|id| module_ukeys.get(id).copied()),
              dependency_type: dep.dependency_type().to_string(),
              user_request: module_dep.map_or_default(|d| d.user_request().to_string()),
              active: conn.is_active(
                module_graph,
                None,
                module_graph_cache,
                side_effects_state_artifact,
                exports_info_artifact,
              ),
            },
          ));
        }
      }
      Some((
        *module_id,
        ModuleConnections {
          dependencies,
          imports,
        },
      ))
    })
    .collect()
}

#[inline(never)]
fn get_origin_exports(used_by_exports: Option<&UsedByExports>) -> ExportUsageExports {
  match used_by_exports.map(|used_by_exports| used_by_exports.condition()) {
    None | Some(UsedByExportsCondition::Bool(true)) => vec![None],
    Some(UsedByExportsCondition::Bool(false)) => {
      if used_by_exports
        .is_some_and(|used_by_exports| !used_by_exports.deferred_pure_checks().is_empty())
      {
        vec![None]
      } else {
        vec![]
      }
    }
    Some(UsedByExportsCondition::Set(exports)) => exports
      .iter()
      .map(|export| Some(ReferencedExportPath::from(std::slice::from_ref(export))))
      .collect::<Vec<_>>(),
  }
}

fn get_esm_import_specifier_target_exports(
  dependency: &ESMImportSpecifierDependency,
  module_graph: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  exports_info_artifact: &ExportsInfoArtifact,
) -> ExportUsageExports {
  dependency
    .get_referenced_exports(
      module_graph,
      module_graph_cache,
      exports_info_artifact,
      None,
    )
    .into_iter()
    .map(|export| (!export.name.is_empty()).then_some(export.name))
    .collect()
}

#[inline(never)]
fn cross_export_usage(
  origin_exports: ExportUsageExports,
  target_exports: ExportUsageExports,
) -> DependencyExportUsage {
  let mut export_usage = Vec::with_capacity(origin_exports.len() * target_exports.len());
  for origin_export in origin_exports {
    for target_export in &target_exports {
      export_usage.push((origin_export.clone(), target_export.clone()));
    }
  }
  export_usage
}

#[inline(never)]
fn dependency_export_usage(
  dependency: &dyn Dependency,
  module_graph: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  exports_info_artifact: &ExportsInfoArtifact,
) -> Option<DependencyExportUsage> {
  if let Some(dependency) = dependency.downcast_ref::<ESMImportSpecifierDependency>() {
    return Some(cross_export_usage(
      get_origin_exports(dependency.used_by_exports()),
      get_esm_import_specifier_target_exports(
        dependency,
        module_graph,
        module_graph_cache,
        exports_info_artifact,
      ),
    ));
  }
  if let Some(dependency) = dependency.downcast_ref::<ESMExportImportedSpecifierDependency>() {
    return Some(get_esm_export_imported_specifier_exports(
      dependency,
      module_graph,
      module_graph_cache,
      exports_info_artifact,
    ));
  }
  if let Some(dependency) = dependency.downcast_ref::<URLDependency>() {
    return Some(cross_export_usage(
      get_origin_exports(dependency.used_by_exports()),
      vec![None],
    ));
  }
  None
}

fn get_esm_export_imported_specifier_target_exports(
  dependency: &ESMExportImportedSpecifierDependency,
  module_graph: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  exports_info_artifact: &ExportsInfoArtifact,
) -> ExportUsageExports {
  let ids = dependency.get_ids(module_graph);
  if dependency.name.is_some() {
    let mode = dependency.get_mode(
      module_graph,
      None,
      module_graph_cache,
      exports_info_artifact,
    );
    match mode {
      ExportMode::Missing
      | ExportMode::LazyMake
      | ExportMode::Unused
      | ExportMode::EmptyStar(_)
      | ExportMode::ReexportUndefined(_) => {
        return vec![];
      }
      ExportMode::ReexportDynamicDefault(_) | ExportMode::DynamicReexport(_) => {
        return vec![None];
      }
      ExportMode::ReexportNamedDefault(mode) => {
        return collect_referenced_target_exports(
          exports_info_artifact,
          mode
            .partial_namespace_export_info
            .as_data(exports_info_artifact),
        );
      }
      ExportMode::ReexportNamespaceObject(mode) => {
        return collect_referenced_target_exports(
          exports_info_artifact,
          mode
            .partial_namespace_export_info
            .as_data(exports_info_artifact),
        );
      }
      ExportMode::ReexportFakeNamespaceObject(mode) => {
        return collect_referenced_target_exports(
          exports_info_artifact,
          mode
            .partial_namespace_export_info
            .as_data(exports_info_artifact),
        );
      }
      ExportMode::NormalReexport(mode) => {
        let mut referenced_exports = Vec::new();
        let target_exports_info = module_graph
          .module_identifier_by_dependency_id(&dependency.id)
          .map(|identifier| exports_info_artifact.get_exports_info_data(identifier));
        for item in &mode.items {
          if item.hidden {
            continue;
          }
          if target_exports_info.is_some_and(|target_exports_info| {
            matches!(
              target_exports_info.is_export_provided(exports_info_artifact, &item.ids),
              Some(ExportProvided::NotProvided)
            )
          }) {
            continue;
          }
          collect_referenced_export_items(
            exports_info_artifact,
            None,
            &mut referenced_exports,
            item.ids.iter().collect(),
            Some(item.export_info.as_data(exports_info_artifact)),
            &mut Default::default(),
          );
        }
        return map_referenced_target_exports(referenced_exports);
      }
    }
  }
  if ids.is_empty() {
    vec![None]
  } else {
    vec![Some(ReferencedExportPath::from(ids))]
  }
}

fn collect_referenced_target_exports(
  exports_info_artifact: &ExportsInfoArtifact,
  export_info: &ExportInfoData,
) -> ExportUsageExports {
  let mut referenced_exports = Vec::new();
  collect_referenced_export_items(
    exports_info_artifact,
    None,
    &mut referenced_exports,
    vec![],
    Some(export_info),
    &mut Default::default(),
  );
  map_referenced_target_exports(referenced_exports)
}

fn map_referenced_target_exports(referenced_exports: Vec<Vec<&Atom>>) -> ExportUsageExports {
  referenced_exports
    .into_iter()
    .map(|ids| {
      if ids.is_empty() {
        None
      } else {
        Some(ids.into_iter().cloned().collect())
      }
    })
    .collect()
}

fn get_esm_star_reexport_hidden_exports(
  dependency: &ESMExportImportedSpecifierDependency,
  module_graph: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  exports_info_artifact: &ExportsInfoArtifact,
) -> Option<HashSet<Atom>> {
  match dependency.get_mode(
    module_graph,
    None,
    module_graph_cache,
    exports_info_artifact,
  ) {
    ExportMode::NormalReexport(mode) => {
      let hidden = mode
        .items
        .into_iter()
        .filter_map(|item| item.hidden.then_some(item.name))
        .collect::<HashSet<_>>();
      (!hidden.is_empty()).then_some(hidden)
    }
    ExportMode::DynamicReexport(mode) => mode.hidden,
    ExportMode::EmptyStar(mode) => mode.hidden,
    _ => None,
  }
}

#[inline(never)]
fn get_esm_export_imported_specifier_exports(
  dependency: &ESMExportImportedSpecifierDependency,
  module_graph: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  exports_info_artifact: &ExportsInfoArtifact,
) -> DependencyExportUsage {
  if let Some(name) = &dependency.name {
    return cross_export_usage(
      vec![Some(ReferencedExportPath::from(std::slice::from_ref(name)))],
      get_esm_export_imported_specifier_target_exports(
        dependency,
        module_graph,
        module_graph_cache,
        exports_info_artifact,
      ),
    );
  }

  let Some(origin_module_identifier) = module_graph.get_parent_module(&dependency.id) else {
    return vec![(None, None)];
  };
  let origin_exports_info = exports_info_artifact.get_exports_info_data(origin_module_identifier);
  if origin_exports_info.other_exports_info().get_used(None) != UsageState::Unused {
    return vec![(None, None)];
  }
  let active_exports = dependency.active_exports(module_graph);
  let target_exports_info = module_graph
    .module_identifier_by_dependency_id(&dependency.id)
    .map(|identifier| exports_info_artifact.get_exports_info_data(identifier));
  let hidden_exports = get_esm_star_reexport_hidden_exports(
    dependency,
    module_graph,
    module_graph_cache,
    exports_info_artifact,
  );
  origin_exports_info
    .exports()
    .values()
    .filter_map(|export_info| {
      let name = export_info.name()?;
      if name == "default"
        || active_exports.contains(name)
        || hidden_exports
          .as_ref()
          .is_some_and(|hidden_exports| hidden_exports.contains(name))
        || export_info.get_used(None) == UsageState::Unused
        || target_exports_info.is_some_and(|target_exports_info| {
          matches!(
            target_exports_info
              .is_export_provided(exports_info_artifact, std::slice::from_ref(name)),
            Some(ExportProvided::NotProvided)
          )
        })
      {
        return None;
      }
      let mut referenced_exports = Vec::new();
      collect_referenced_export_items(
        exports_info_artifact,
        None,
        &mut referenced_exports,
        vec![name],
        Some(export_info),
        &mut Default::default(),
      );
      Some(map_referenced_target_exports(referenced_exports))
    })
    .flatten()
    .map(|export| (export.clone(), export))
    .collect()
}

pub fn collect_export_usage_dependencies(
  modules: &IdentifierMap<&ModuleRef>,
  module_graph: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  exports_info_artifact: &ExportsInfoArtifact,
) -> Vec<RsdoctorExportUsageDependency> {
  modules
    .keys()
    .flat_map(|module_id| {
      module_graph
        .get_outgoing_connections(module_id)
        .flat_map(|conn| {
          let dependency = module_graph.dependency_by_id(&conn.dependency_id);
          let Some(export_usages) = dependency_export_usage(
            dependency,
            module_graph,
            module_graph_cache,
            exports_info_artifact,
          ) else {
            return vec![];
          };
          if export_usages.is_empty() {
            return vec![];
          }

          let dependency_id = conn.dependency_id;
          let loc = dependency.loc().map(|l| l.to_string());
          let origin_module_identifier = conn.original_module_identifier.unwrap_or(*module_id);
          let target_module_identifier = *conn.module_identifier();

          export_usages
            .into_iter()
            .map(
              |(origin_export, target_export)| RsdoctorExportUsageDependency {
                dependency_id,
                origin_module_identifier,
                target_module_identifier,
                origin_export,
                target_export,
                loc: loc.clone(),
              },
            )
            .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>()
    })
    .collect::<Vec<_>>()
}

#[inline(never)]
fn is_origin_export_used(
  candidate: &RsdoctorExportUsageDependency,
  exports_info_artifact: &ExportsInfoArtifact,
) -> bool {
  let Some(origin_export) = &candidate.origin_export else {
    return true;
  };
  let origin_exports_info =
    exports_info_artifact.get_exports_info_data(&candidate.origin_module_identifier);
  origin_exports_info.get_used(exports_info_artifact, origin_export, None) != UsageState::Unused
}

fn dependency_has_impure_deferred_pure_checks(
  dependency: &dyn Dependency,
  module_graph: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
) -> bool {
  dependency
    .downcast_ref::<ESMImportSpecifierDependency>()
    .and_then(|dependency| dependency.used_by_exports())
    .or_else(|| {
      dependency
        .downcast_ref::<URLDependency>()
        .and_then(|dependency| dependency.used_by_exports())
    })
    .is_some_and(|used_by_exports| {
      has_impure_deferred_pure_checks(module_graph, exports_info_artifact, used_by_exports)
    })
}

pub fn collect_active_export_usage_dependencies(
  candidates: &[RsdoctorExportUsageDependency],
  module_graph: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  side_effects_state_artifact: &SideEffectsStateArtifact,
  exports_info_artifact: &ExportsInfoArtifact,
) -> Vec<RsdoctorExportUsageDependency> {
  candidates
    .iter()
    .filter(|candidate| {
      let dependency = module_graph.dependency_by_id(&candidate.dependency_id);
      if !dependency_has_impure_deferred_pure_checks(
        dependency,
        module_graph,
        exports_info_artifact,
      ) && !is_origin_export_used(candidate, exports_info_artifact)
      {
        return false;
      }
      module_graph
        .connection_by_dependency_id(&candidate.dependency_id)
        .is_some_and(|connection| {
          connection.is_active(
            module_graph,
            None,
            module_graph_cache,
            side_effects_state_artifact,
            exports_info_artifact,
          )
        })
    })
    .cloned()
    .collect::<Vec<_>>()
}

pub fn collect_export_usage_edges(
  dependencies: Vec<RsdoctorExportUsageDependency>,
  module_ukeys: &IdentifierMap<ModuleUkey>,
) -> Vec<RsdoctorExportUsageEdge> {
  let stringify = |path: ReferencedExportPath| path.iter().map(ToString::to_string).collect();
  dependencies
    .into_iter()
    .filter_map(|dependency| {
      let origin_module = *module_ukeys.get(&dependency.origin_module_identifier)?;
      let target_module = *module_ukeys.get(&dependency.target_module_identifier)?;

      Some(RsdoctorExportUsageEdge {
        origin_module,
        origin_export: dependency.origin_export.map(stringify),
        target_module,
        target_export: dependency.target_export.map(stringify),
        dependency_id: dependency.dependency_id.as_u32().to_string(),
        loc: dependency.loc,
      })
    })
    .collect::<Vec<_>>()
}

pub fn collect_module_ids(
  modules: &IdentifierMap<&ModuleRef>,
  module_ukeys: &IdentifierMap<ModuleUkey>,
  module_ids: &ModuleIdsArtifact,
) -> Vec<RsdoctorModuleId> {
  modules
    .keys()
    .par_bridge()
    .filter_map(|module_id| {
      let render_id = ChunkGraph::get_module_id(module_ids, *module_id).map(|s| s.to_string())?;
      let module_ukey = module_ukeys.get(module_id)?;
      Some(RsdoctorModuleId {
        module: *module_ukey,
        render_id,
      })
    })
    .collect::<Vec<_>>()
}

pub fn collect_connections_only_imports(
  grouped: HashMap<ModuleUkey, Vec<RsdoctorConnectionsOnlyImportConnection>>,
  module_ukey_to_info: &HashMap<ModuleUkey, (String, bool)>,
) -> Vec<RsdoctorConnectionsOnlyImport> {
  grouped
    .into_iter()
    .filter_map(|(module_ukey, connections)| {
      let (path, is_entry) = module_ukey_to_info.get(&module_ukey)?;

      // Entry modules are expected to be referenced directly — skip them.
      if *is_entry {
        return None;
      }

      // Check if there is exactly one active connection
      let active_connections: Vec<_> = connections.into_iter().filter(|c| c.active).collect();
      if active_connections.len() != 1 {
        return None;
      }

      Some(RsdoctorConnectionsOnlyImport {
        module_ukey,
        module_path: path.clone(),
        connections: active_connections,
      })
    })
    .collect::<Vec<_>>()
}
