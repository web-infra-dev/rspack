use std::{
  borrow::Cow,
  fmt::Debug,
  sync::{Arc, RwLock},
};

use rayon::prelude::*;
use rspack_collections::{IdentifierMap, IdentifierSet};
use rspack_core::{
  AsyncModulesArtifact, BoxModule, BuildMetaExportsType, Compilation, CompilationFinishModules,
  CompilationOptimizeDependencies, ConnectionState, DependencyExtraMeta, DependencyId,
  ExportProvided, ExportsInfoArtifact, ExportsType, FactoryMeta, GetTargetResult, Logger, Module,
  ModuleFactoryCreateData, ModuleGraph, ModuleGraphCacheArtifact, ModuleGraphConnection,
  ModuleIdentifier, NormalModuleFactoryModule, NormalModuleFactoryModuleData,
  OptimizationBailoutItem, Plugin, ResolveFilterFnTy, ResolvedExportInfoTarget,
  SideEffectsDoOptimize, SideEffectsDoOptimizeMoveTarget, SideEffectsOptimizeArtifact,
  SideEffectsState, SideEffectsStateArtifact,
  build_module_graph::BuildModuleGraphArtifact,
  can_move_target, get_target,
  incremental::{self, IncrementalPasses, Mutation},
};
use rspack_error::{Diagnostic, Result};
use rspack_fs::FsResultToIoResultExt;
use rspack_hook::{plugin, plugin_hook};
use rspack_paths::{InternedPath, Utf8Path, Utf8PathBuf, Utf8PathExt};
use rustc_hash::FxHashMap;
use serde_json::Value;

use crate::{
  Atom, FLAG_DEPENDENCY_EXPORTS_STAGE, JS_DEFAULT_KEYWORD, deferred_pure_check_is_impure,
  dependency::{
    CommonJsExportRequireDependency, ESMExportImportedSpecifierDependency,
    ESMImportSpecifierDependency,
  },
};

pub static SIDE_EFFECTS_FLAG_PLUGIN_STAGE: i32 = FLAG_DEPENDENCY_EXPORTS_STAGE + 10;
const CALL_WITH_SIDE_EFFECTS_BAILOUT: &str = "Call with side effects";

#[derive(Debug)]
struct OwningSideEffects {
  side_effects: Value,
  package_root: Utf8PathBuf,
}

#[derive(Debug, Default)]
struct OwningSideEffectsResult {
  owning: Option<OwningSideEffects>,
  file_dependencies: Vec<InternedPath>,
  missing_dependencies: Vec<InternedPath>,
}

impl OwningSideEffectsResult {
  fn add_dependencies(&self, data: &mut ModuleFactoryCreateData) {
    data.add_file_dependencies(self.file_dependencies.iter().cloned());
    data.add_missing_dependencies(self.missing_dependencies.iter().cloned());
  }
}

fn is_valid_side_effects(value: &Value) -> bool {
  match value {
    Value::Bool(_) | Value::String(_) => true,
    // Validate the entire array before matching can short-circuit.
    Value::Array(patterns) => patterns.iter().all(Value::is_string),
    _ => false,
  }
}

fn get_side_effects_from_package_json(side_effects: &Value, relative_path: &Utf8Path) -> bool {
  let matches = |pattern: &str| glob_match_with_normalized_pattern(pattern, relative_path.as_str());
  match side_effects {
    Value::Bool(b) => *b,
    Value::String(pattern) => matches(pattern),
    Value::Array(patterns) => patterns.iter().filter_map(Value::as_str).any(matches),
    _ => unreachable!("sideEffects must be validated before matching"),
  }
}

fn glob_match_with_normalized_pattern(pattern: &str, string: &str) -> bool {
  let pattern = pattern.trim_start_matches("./");
  let string = string.trim_start_matches("./");

  if pattern.contains('/') {
    fast_glob::glob_match(pattern, string)
  } else {
    fast_glob::glob_match(&rspack_util::concat_string!("**/", pattern), string)
  }
}

#[plugin]
#[derive(Debug, Default)]
pub struct SideEffectsFlagPlugin {
  analyze_side_effects_free: bool,
  owning_side_effects_cache: RwLock<FxHashMap<Utf8PathBuf, Arc<OwningSideEffectsResult>>>,
}

impl SideEffectsFlagPlugin {
  pub fn new(analyze_side_effects_free: bool) -> Self {
    Self::new_inner(analyze_side_effects_free, Default::default())
  }

  fn get_cached_owning_side_effects(
    &self,
    description_root: &Utf8Path,
  ) -> Option<Arc<OwningSideEffectsResult>> {
    self
      .owning_side_effects_cache
      .read()
      .expect("sideEffects cache lock should not be poisoned")
      .get(description_root)
      .cloned()
  }

  async fn resolve_owning_side_effects(
    &self,
    data: &mut ModuleFactoryCreateData,
    description_root: &Utf8Path,
  ) -> Arc<OwningSideEffectsResult> {
    let fs = data.fs();
    let mut dir = description_root.parent();
    let mut result = OwningSideEffectsResult::default();

    while let Some(current) = dir {
      if current.file_name() == Some("node_modules") {
        break;
      }

      let description_file = current.join("package.json");
      match fs.read(&description_file).await.to_io_result() {
        Ok(content) => {
          result
            .file_dependencies
            .push(description_file.as_path().into());
          // An unreadable manifest cannot be overridden by an outer declaration.
          let Ok(mut description) = serde_json::from_slice::<Value>(&content) else {
            break;
          };
          if let Some(side_effects) = description
            .get_mut("sideEffects")
            .filter(|value| is_valid_side_effects(value))
          {
            result.owning = Some(OwningSideEffects {
              side_effects: side_effects.take(),
              package_root: current.to_path_buf(),
            });
            break;
          }
          if description.get("name").is_some() || description.get("sideEffects").is_some() {
            break;
          }
        }
        Err(err) => {
          if err.kind() == std::io::ErrorKind::NotFound {
            result
              .missing_dependencies
              .push(description_file.as_path().into());
          } else {
            result
              .file_dependencies
              .push(description_file.as_path().into());
            break;
          }
        }
      }

      dir = current.parent();
    }

    result.add_dependencies(data);
    let result = Arc::new(result);
    self
      .owning_side_effects_cache
      .write()
      .expect("sideEffects cache lock should not be poisoned")
      .insert(description_root.to_path_buf(), result.clone());
    result
  }
}

#[plugin_hook(NormalModuleFactoryModule for SideEffectsFlagPlugin,tracing=false)]
async fn nmf_module<'a>(
  &self,
  data: &mut ModuleFactoryCreateData,
  module_data: &NormalModuleFactoryModuleData<'a>,
  module: &mut BoxModule,
) -> Result<()> {
  if let Some(has_side_effects) = module_data.side_effects {
    module.set_factory_meta(FactoryMeta {
      side_effect_free: Some(!has_side_effects),
    });
    return Ok(());
  }

  let resource_data = module_data.resource_data;
  let Some(resource_path) = resource_data.path() else {
    return Ok(());
  };
  let Some(description) = resource_data.description() else {
    return Ok(());
  };
  let package_path = description.path();
  let side_effects_value = description.get(["sideEffects"]);
  let direct = side_effects_value
    .as_deref()
    .filter(|value| is_valid_side_effects(value));
  let inherited;
  let (side_effects, package_path) = if let Some(side_effects) = direct {
    (side_effects, package_path)
  } else {
    // A named package owns its metadata boundary even when it omits sideEffects.
    if description.get(["name"]).is_some() || side_effects_value.is_some() {
      return Ok(());
    }

    let description_root = package_path;
    // Check the resolved file so symlinked packages have the same answer for all imports.
    if !resource_path
      .components()
      .any(|component| component.as_str() == "node_modules")
    {
      return Ok(());
    }

    inherited = if let Some(cached) = self.get_cached_owning_side_effects(description_root) {
      cached.add_dependencies(data);
      cached
    } else {
      // Keep the filesystem lookup future out of the per-module hook.
      Box::pin(self.resolve_owning_side_effects(data, description_root)).await
    };
    let Some(owning) = &inherited.owning else {
      return Ok(());
    };
    (&owning.side_effects, owning.package_root.as_path())
  };
  let has_side_effects = side_effects.as_bool().unwrap_or_else(|| {
    let relative_path = resource_path.relative_cow(package_path);
    get_side_effects_from_package_json(side_effects, &relative_path)
  });

  module.set_factory_meta(FactoryMeta {
    side_effect_free: Some(!has_side_effects),
  });
  Ok(())
}

// run after exports info are set
#[plugin_hook(CompilationFinishModules for SideEffectsFlagPlugin, stage = SIDE_EFFECTS_FLAG_PLUGIN_STAGE)]
async fn finish_modules(
  &self,
  compilation: &Compilation,
  _modules: &mut AsyncModulesArtifact,
  exports_info_artifact: &mut ExportsInfoArtifact,
  side_effects_state_artifact: &mut SideEffectsStateArtifact,
) -> Result<()> {
  side_effects_state_artifact.clear();
  if !self.analyze_side_effects_free {
    return Ok(());
  }

  let module_graph = compilation.get_module_graph();
  for (module_identifier, module) in module_graph.modules() {
    let build_info = module.build_info();
    if build_info.deferred_pure_checks.is_empty() {
      continue;
    }

    let baseline_side_effect_free = module.build_meta().side_effect_free();

    let has_impure_deferred_check =
      // find the first deferred pure check that resolves to an impure target
      build_info
        .deferred_pure_checks
        .iter()
        .any(|deferred_check| {
          deferred_pure_check_is_impure(
            module_graph,
            exports_info_artifact,
            &deferred_check.dep_id,
            &deferred_check.atom,
          )
        });

    side_effects_state_artifact.insert(
      *module_identifier,
      SideEffectsState {
        side_effect_free: baseline_side_effect_free && !has_impure_deferred_check,
        optimization_bailouts_to_add: if has_impure_deferred_check {
          vec![OptimizationBailoutItem::Message(String::from(
            CALL_WITH_SIDE_EFFECTS_BAILOUT,
          ))]
        } else {
          Vec::new()
        },
        optimization_bailouts_to_remove: vec![OptimizationBailoutItem::Message(String::from(
          CALL_WITH_SIDE_EFFECTS_BAILOUT,
        ))],
      },
    );
  }

  Ok(())
}

#[plugin_hook(CompilationOptimizeDependencies for SideEffectsFlagPlugin,tracing=false)]
async fn optimize_dependencies(
  &self,
  compilation: &Compilation,
  side_effects_optimize_artifact: &mut SideEffectsOptimizeArtifact,
  build_module_graph_artifact: &mut BuildModuleGraphArtifact,
  exports_info_artifact: &mut ExportsInfoArtifact,
  _diagnostics: &mut Vec<Diagnostic>,
) -> Result<Option<bool>> {
  let logger = compilation.get_logger("rspack.SideEffectsFlagPlugin");
  let start = logger.time("update connections");

  let (side_effects_state_map, star_passthrough_targets, default_reexports) = {
    let module_graph = &build_module_graph_artifact.module_graph;
    let side_effects_state_artifact = &build_module_graph_artifact.side_effects_state_artifact;

    let states: Vec<_> = module_graph
      .modules_par()
      .map(|(module_identifier, module)| {
        let state = module.get_side_effects_connection_state(
          module_graph,
          &compilation.module_graph_cache_artifact,
          side_effects_state_artifact,
          &mut Default::default(),
          &mut Default::default(),
        );
        let star_passthrough_target = (state == ConnectionState::Active(false)
          && has_single_star_reexport(module.as_ref())
          && matches!(
            exports_info_artifact
              .get_exports_info_data(module_identifier)
              .other_exports_info()
              .provided(),
            Some(ExportProvided::NotProvided)
          ))
        .then(|| {
          module_graph
            .module_identifier_by_dependency_id(&module.build_info().all_star_exports[0])
            .copied()
        })
        .flatten();
        // Only these modules can confuse an interop default with a literal
        // exports.default target. Keep ordinary ESM chains on the fast path.
        let reexports_default = state == ConnectionState::Active(false)
          && module.build_meta().exports_type() != BuildMetaExportsType::Namespace
          && exports_info_artifact
            .get_exports_info_data(module_identifier)
            .get_read_only_export_info(&JS_DEFAULT_KEYWORD)
            .target_is_set();
        (
          *module_identifier,
          state,
          star_passthrough_target,
          reexports_default,
        )
      })
      .collect();

    let mut side_effects_state_map: IdentifierMap<ConnectionState> =
      IdentifierMap::with_capacity_and_hasher(states.len(), Default::default());
    let mut star_passthrough_targets: IdentifierMap<ModuleIdentifier> = IdentifierMap::default();
    let mut default_reexports = IdentifierSet::default();
    for (module_identifier, state, star_passthrough_target, reexports_default) in states {
      if reexports_default {
        default_reexports.insert(module_identifier);
      }
      side_effects_state_map.insert(module_identifier, state);
      if let Some(target) = star_passthrough_target {
        star_passthrough_targets.insert(module_identifier, target);
      }
    }
    (
      side_effects_state_map,
      star_passthrough_targets,
      default_reexports,
    )
  };
  let module_graph = build_module_graph_artifact.get_module_graph();

  if self.analyze_side_effects_free {
    // `finish_modules` may change the side-effect state of modules that were not part of the
    // incremental mutation frontier. Reuse of the previous optimize artifact can therefore keep
    // stale connection rewrites alive, so pure-function analysis falls back to a full refresh here.
    side_effects_optimize_artifact.clear();
  }

  let inner_start = logger.time("prepare connections");
  let modules: Vec<_> = if !self.analyze_side_effects_free
    && let Some(mutations) = compilation
      .incremental
      .mutations_read(IncrementalPasses::OPTIMIZE_DEPENDENCIES)
    && !side_effects_optimize_artifact.is_empty()
  {
    side_effects_optimize_artifact.retain(|dependency_id, do_optimize| {
      let dep_exist = module_graph
        .connection_by_dependency_id(dependency_id)
        .is_some();
      let target_module_exist = module_graph
        .module_by_identifier(&do_optimize.target_module)
        .is_some();
      dep_exist && target_module_exist
    });

    fn affected_incoming_modules(
      module: &ModuleIdentifier,
      module_graph: &ModuleGraph,
      modules: &mut IdentifierSet,
    ) {
      for connection in module_graph.get_incoming_connections(module) {
        let Some(original_module) = connection.original_module_identifier else {
          continue;
        };
        if modules.contains(&original_module) {
          continue;
        }
        let dep = module_graph.dependency_by_id(&connection.dependency_id);
        // A redirect through require() also depends on the final module's exports type.
        if (dep.is::<ESMExportImportedSpecifierDependency>()
          || dep.is::<CommonJsExportRequireDependency>())
          && modules.insert(original_module)
        {
          affected_incoming_modules(&original_module, module_graph, modules);
        }
      }
    }

    let changed_modules = mutations.iter().filter_map(|mutation| match mutation {
      Mutation::ModuleAdd { module } | Mutation::ModuleUpdate { module } => Some(module),
      _ => None,
    });
    let mut modules = IdentifierSet::default();
    // Walk re-exports before adding outgoing targets. Otherwise a second changed
    // module can look visited just because the first one imports it.
    for module in changed_modules.clone() {
      if modules.insert(*module) {
        affected_incoming_modules(module, module_graph, &mut modules);
      }
    }
    for module in changed_modules {
      modules.extend(
        module_graph
          .get_outgoing_connections(module)
          .map(|connection| *connection.module_identifier()),
      );
    }

    tracing::debug!(target: incremental::TRACING_TARGET, passes = %IncrementalPasses::OPTIMIZE_DEPENDENCIES, %mutations, ?modules);
    let logger = compilation.get_logger("rspack.incremental.optimizeDependencies");
    logger.log(format!(
      "{} modules are affected, {} in total",
      modules.len(),
      module_graph.modules_len()
    ));

    modules
      .into_iter()
      .filter(|module| side_effects_state_map[module] == ConnectionState::Active(false))
      .collect()
  } else {
    side_effects_state_map
      .iter()
      .filter_map(|(&module, &state)| (state == ConnectionState::Active(false)).then_some(module))
      .collect()
  };
  logger.time_end(inner_start);

  let inner_start = logger.time("find optimizable connections");
  let optimized_connections = modules
    .par_iter()
    .flat_map(|module| {
      module_graph
        .get_incoming_connections(module)
        .collect::<Vec<_>>()
    })
    .map(|connection| {
      (
        connection.dependency_id,
        can_optimize_connection(
          connection,
          &side_effects_state_map,
          &build_module_graph_artifact.side_effects_state_artifact,
          &star_passthrough_targets,
          &default_reexports,
          module_graph,
          &compilation.module_graph_cache_artifact,
          exports_info_artifact,
        ),
      )
    })
    // A full refresh starts with an empty artifact, so misses need no removal.
    .filter(|(_, result)| !self.analyze_side_effects_free || result.is_some())
    .collect::<Vec<_>>();
  for (dep_id, can_optimize) in optimized_connections {
    if let Some(do_optimize) = can_optimize {
      side_effects_optimize_artifact.insert(dep_id, do_optimize);
    } else {
      side_effects_optimize_artifact.remove(&dep_id);
    }
  }
  logger.time_end(inner_start);

  let mut do_optimizes = side_effects_optimize_artifact
    .iter()
    .map(|(dependency, do_optimize)| (*dependency, do_optimize.clone()))
    .collect::<Vec<_>>();
  do_optimizes.sort_unstable_by_key(|(dependency, _)| *dependency);

  let inner_start = logger.time("do optimize connections");
  // The first pass contains distinct dependency IDs. Later passes only redirect them again.
  build_module_graph_artifact
    .get_module_graph_mut()
    .reserve_dependency_extra_meta(do_optimizes.len());
  let mut do_optimized_count = 0;
  while !do_optimizes.is_empty() {
    do_optimized_count += do_optimizes.len();

    let module_graph = build_module_graph_artifact.get_module_graph_mut();

    let new_connections: Vec<_> = do_optimizes
      .into_iter()
      .map(|(dependency, do_optimize)| {
        do_optimize_connection(dependency, do_optimize, module_graph, exports_info_artifact)
      })
      .collect();

    let module_graph = build_module_graph_artifact.get_module_graph();
    do_optimizes = new_connections
      .into_par_iter()
      .filter(|(_, module)| side_effects_state_map[module] == ConnectionState::Active(false))
      .filter_map(|(connection, _)| module_graph.connection_by_dependency_id(&connection))
      .filter_map(|connection| {
        can_optimize_connection(
          connection,
          &side_effects_state_map,
          &build_module_graph_artifact.side_effects_state_artifact,
          &star_passthrough_targets,
          &default_reexports,
          module_graph,
          &compilation.module_graph_cache_artifact,
          exports_info_artifact,
        )
        .map(|i| (connection.dependency_id, i))
      })
      .collect();
    do_optimizes.sort_unstable_by_key(|(dependency, _)| *dependency);
  }
  logger.time_end(inner_start);

  build_module_graph_artifact
    .side_effects_state_artifact
    .set_module_evaluation_side_effects_states(side_effects_state_map);

  logger.time_end(start);
  logger.log(format!("optimized {do_optimized_count} connections"));
  Ok(None)
}

#[tracing::instrument(skip_all)]
fn do_optimize_connection(
  dependency: DependencyId,
  do_optimize: SideEffectsDoOptimize,
  module_graph: &mut ModuleGraph,
  exports_info_artifact: &mut ExportsInfoArtifact,
) -> (DependencyId, ModuleIdentifier) {
  let SideEffectsDoOptimize {
    ids,
    target_module,
    need_move_target,
  } = do_optimize;
  module_graph.do_update_module(&dependency, &target_module);
  module_graph.set_dependency_extra_meta(
    dependency,
    DependencyExtraMeta {
      ids,
      explanation: Some("(skipped side-effect-free modules)"),
    },
  );
  if let Some(SideEffectsDoOptimizeMoveTarget {
    export_info,
    target_export,
  }) = need_move_target
  {
    export_info
      .as_data_mut(exports_info_artifact)
      .do_move_target(dependency, target_export);
  }
  (dependency, target_module)
}

fn has_single_star_reexport(module: &dyn Module) -> bool {
  let build_info = module.build_info();
  // `export *` never forwards `default`, so a default export does not change what star consumers see.
  build_info.all_star_exports.len() == 1
    && build_info
      .esm_named_exports
      .iter()
      .all(|name| *name == *JS_DEFAULT_KEYWORD)
}

#[tracing::instrument("can_optimize_connection", level = "trace", skip_all)]
#[allow(clippy::too_many_arguments)]
fn can_optimize_connection(
  connection: &ModuleGraphConnection,
  side_effects_state_map: &IdentifierMap<ConnectionState>,
  side_effects_state_artifact: &SideEffectsStateArtifact,
  star_passthrough_targets: &IdentifierMap<ModuleIdentifier>,
  default_reexports: &IdentifierSet,
  module_graph: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  exports_info_artifact: &ExportsInfoArtifact,
) -> Option<SideEffectsDoOptimize> {
  let original_module = connection.original_module_identifier?;
  let is_preserved = |module: &ModuleIdentifier| {
    side_effects_state_artifact.is_side_effects_preserved(module, &original_module)
  };
  if is_preserved(connection.module_identifier()) {
    return None;
  }
  let dependency_id = connection.dependency_id;
  let dep = module_graph.dependency_by_id(&dependency_id);

  if let Some(dep) = dep.downcast_ref::<ESMExportImportedSpecifierDependency>()
    && dep.name.is_none()
  {
    // The export targets of a star re-export point at this dependency and keep their names,
    // so they follow the connection once it is updated and need no move.
    let mut target_module = *connection.module_identifier();
    let mut hops = 0;
    while !is_preserved(&target_module)
      && let Some(next) = star_passthrough_targets.get(&target_module)
    {
      if hops == star_passthrough_targets.len() {
        return None;
      }
      target_module = *next;
      hops += 1;
    }
    if hops == 0 || target_module == original_module {
      return None;
    }
    return Some(SideEffectsDoOptimize {
      ids: dep.get_ids(module_graph).to_vec(),
      target_module,
      need_move_target: None,
    });
  }

  let is_default_reexport = |target: &ResolvedExportInfoTarget| {
    matches!(target.export.as_deref(), Some([first, ..]) if *first == *JS_DEFAULT_KEYWORD)
      && default_reexports.contains(&target.module)
      && module_graph
        .dependency_by_id(&target.dependency)
        .is::<ESMExportImportedSpecifierDependency>()
  };
  let side_effect_free = |target: &ResolvedExportInfoTarget| {
    side_effects_state_map[&target.module] == ConnectionState::Active(false)
      && !is_preserved(&target.module)
  };
  // Select the filter once per connection, outside the recursive target walk.
  let resolve_filter: &ResolveFilterFnTy<'_> = if default_reexports.is_empty() {
    &side_effect_free
  } else {
    &|target| side_effect_free(target) && !is_default_reexport(target)
  };
  let target_exports_type = |module: &ModuleIdentifier| {
    let strict = module_graph
      .module_by_identifier(&original_module)?
      .get_strict_esm_module();
    Some(module_graph.module_by_identifier(module)?.get_exports_type(
      module_graph,
      module_graph_cache,
      exports_info_artifact,
      strict,
    ))
  };
  let esm_target = |mut target: ResolvedExportInfoTarget, ids: &[Atom]| {
    if !module_graph.can_update_module(&dependency_id, &target.module) {
      return None;
    }
    if !module_graph
      .dependency_by_id(&target.dependency)
      .is::<CommonJsExportRequireDependency>()
    {
      // A strict ESM bridge can expose the whole CJS object as its default
      // while its consumer would read the literal exports.default (or vice versa).
      if is_default_reexport(&target)
        && let Some(parent) = module_graph.get_parent_module(&target.dependency)
        && module_graph
          .module_by_identifier(parent)?
          .get_strict_esm_module()
          != module_graph
            .module_by_identifier(&original_module)?
            .get_strict_esm_module()
      {
        return None;
      }
      return Some(target);
    }

    // A CJS re-export reads the value returned by require(). Express that value
    // in the importing module's ESM interop mode before appending its property path.
    let exports_type = target_exports_type(&target.module)?;
    let first = target
      .export
      .as_deref()
      .and_then(|path| path.first())
      .or_else(|| ids.get(1));
    let interop_property = first.is_some_and(|name| name == "default" || name == "__esModule");
    match exports_type {
      // Dynamic interop can unwrap a flagged module or synthesize __esModule.
      ExportsType::Dynamic if interop_property => return None,
      ExportsType::DefaultOnly => {}
      ExportsType::DefaultWithNamed if first.is_none() || interop_property => {}
      _ => return Some(target),
    }

    target
      .export
      .get_or_insert_with(Vec::new)
      .insert(0, JS_DEFAULT_KEYWORD.clone());
    Some(target)
  };

  if let Some(dep) = dep.downcast_ref::<ESMExportImportedSpecifierDependency>()
    && let Some(name) = &dep.name
  {
    let exports_info = exports_info_artifact.get_exports_info_data(&original_module);
    let export_info = exports_info.get_export_info_without_mut_module_graph(name);

    let target = can_move_target(
      &export_info,
      module_graph,
      exports_info_artifact,
      resolve_filter,
    )?;
    let ids = dep.get_ids(module_graph);
    let target = esm_target(target, ids)?;
    let processed_ids = target.export.as_ref().map_or_else(
      || ids.get(1..).unwrap_or_default().to_vec(),
      |item| {
        let mut ret = item.clone();
        ret.extend_from_slice(ids.get(1..).unwrap_or_default());
        ret
      },
    );
    let need_move_target = match export_info {
      Cow::Borrowed(export_info) => Some(SideEffectsDoOptimizeMoveTarget {
        export_info: export_info.id(),
        target_export: target.export,
      }),
      Cow::Owned { .. } => None,
    };

    return Some(SideEffectsDoOptimize {
      ids: processed_ids,
      target_module: target.module,
      need_move_target,
    });
  }

  if let Some(dep) = dep.downcast_ref::<ESMImportSpecifierDependency>()
    && !dep.namespace_object_as_context
    && let ids = dep.get_ids(module_graph)
    && !ids.is_empty()
  {
    let exports_info = exports_info_artifact.get_exports_info_data(connection.module_identifier());
    let export_info = exports_info.get_export_info_without_mut_module_graph(&ids[0]);

    let Some(GetTargetResult::Target(target)) = get_target(
      &export_info,
      module_graph,
      exports_info_artifact,
      resolve_filter,
    ) else {
      return None;
    };

    // Import specifiers start resolution at the first property, before the
    // filter sees the incoming ESM edge. This also covers repeated redirects.
    if !default_reexports.is_empty()
      && ids[0] == *JS_DEFAULT_KEYWORD
      && default_reexports.contains(connection.module_identifier())
      && matches!(
        target_exports_type(connection.module_identifier())?,
        ExportsType::DefaultOnly | ExportsType::DefaultWithNamed
      )
    {
      return None;
    }
    let target = esm_target(target, ids)?;

    let processed_ids = target.export.map_or_else(
      || ids[1..].to_vec(),
      |mut item| {
        item.extend_from_slice(&ids[1..]);
        item
      },
    );

    return Some(SideEffectsDoOptimize {
      ids: processed_ids,
      target_module: target.module,
      need_move_target: None,
    });
  }

  None
}

impl Plugin for SideEffectsFlagPlugin {
  fn name(&self) -> &'static str {
    "SideEffectsFlagPlugin"
  }

  fn clear_cache(&self, _id: rspack_core::CompilationId) {
    self
      .owning_side_effects_cache
      .write()
      .expect("sideEffects cache lock should not be poisoned")
      .clear();
  }

  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx
      .normal_module_factory_hooks
      .module
      .tap(nmf_module::new(self));

    ctx
      .compilation_hooks
      .finish_modules
      .tap(finish_modules::new(self));

    ctx
      .compilation_hooks
      .optimize_dependencies
      .tap(optimize_dependencies::new(self));
    Ok(())
  }
}

#[cfg(test)]
mod test_side_effects {
  use super::*;

  fn get_side_effects_from_package_json_helper(
    side_effects_config: Vec<&str>,
    relative_path: &str,
  ) -> bool {
    assert!(!side_effects_config.is_empty());
    let relative_path = Utf8Path::new(relative_path);
    let side_effects = if side_effects_config.len() > 1 {
      Value::from(side_effects_config)
    } else {
      Value::from(side_effects_config[0])
    };
    assert!(is_valid_side_effects(&side_effects));

    get_side_effects_from_package_json(&side_effects, relative_path)
  }

  #[test]
  fn cases() {
    assert!(get_side_effects_from_package_json_helper(
      vec!["./src/**/*.js"],
      "./src/x/y/z.js"
    ));
    assert!(get_side_effects_from_package_json_helper(
      vec!["./src/index.js", "./src/selection/index.js"],
      "./src/selection/index.js"
    ));
    assert!(!get_side_effects_from_package_json_helper(
      vec!["./src/**/*.js"],
      "./x.js"
    ));
    assert!(get_side_effects_from_package_json_helper(
      vec!["./**/src/x/y/z.js"],
      "./src/x/y/z.js"
    ));
    // 				"./src/x/y/z.js",
    // 				"./src/**/z.js",
    assert!(get_side_effects_from_package_json_helper(
      vec!["./src/**/z.js"],
      "./src/x/y/z.js"
    ));
    // 				"./src/x/y/z.js",
    // 				"./**/x/**/z.js",
    assert!(get_side_effects_from_package_json_helper(
      vec!["./**/x/**/z.js"],
      "./src/x/y/z.js"
    ));
    // 				"./src/x/y/z.js",
    // 				"./**/src/**",
    assert!(get_side_effects_from_package_json_helper(
      vec!["./**/src/**"],
      "./src/x/y/z.js"
    ));
    // 				"./src/x/y/z.js",
    // 				"./**/src/*",
    assert!(!get_side_effects_from_package_json_helper(
      vec!["./src/x/y/z.js"],
      "./**/src/*"
    ));
    // 				"./src/x/y/z.js",
    // 				"*.js",
    assert!(get_side_effects_from_package_json_helper(
      vec!["*.js"],
      "./src/x/y/z.js"
    ));
    // 				"./src/x/y/z.js",
    // 				"x/**/z.js",
    assert!(!get_side_effects_from_package_json_helper(
      vec!["./src/x/y/z.js"],
      "x/**/z.js"
    ));
    // 				"./src/x/y/z.js",
    // 				"src/**/z.js",
    assert!(get_side_effects_from_package_json_helper(
      vec!["./src/**/z.js"],
      "./src/x/y/z.js"
    ));
    // 				"./src/x/y/z.js",
    // 				"src/**/{x,y,z}.js",
    assert!(get_side_effects_from_package_json_helper(
      vec!["src/**/{x,y,z}.js"],
      "./src/x/y/z.js"
    ));
    // 				"./src/x/y/z.js",
    // 				"src/**/[x-z].js",
    assert!(get_side_effects_from_package_json_helper(
      vec!["./src/**/[x-z].js"],
      "./src/x/y/z.js"
    ));
    // 		const array = ["./src/**/*.js", "./dirty.js"];
    assert!(get_side_effects_from_package_json_helper(
      vec!["./src/**/*.js", "./dirty.js"],
      "./src/x/y/z.js"
    ));
    assert!(get_side_effects_from_package_json_helper(
      vec!["./src/**/*.js", "./dirty.js"],
      "./dirty.js"
    ));
    assert!(!get_side_effects_from_package_json_helper(
      vec!["./src/**/*.js", "./dirty.js"],
      "./clean.js"
    ));
    assert!(get_side_effects_from_package_json_helper(
      vec!["./src/**/*/z.js"],
      "./src/x/y/z.js"
    ));
  }
}
