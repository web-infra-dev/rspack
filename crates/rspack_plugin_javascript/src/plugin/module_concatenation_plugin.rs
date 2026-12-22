mod bailout;
mod topological;

use std::{borrow::Cow, collections::VecDeque, sync::Arc};

use itertools::Itertools;
use rayon::prelude::*;
use rspack_collections::{IdentifierIndexSet, IdentifierMap, IdentifierSet, SsoHashSet};
use rspack_core::{
  BoxModule, ChunkUkey, Compilation, CompilationOptimizeChunkModules, ConstDependency,
  DependenciesBlock, Dependency, DependencyId, DependencyType, ExportInfoData, ExportMode,
  ExportProvided, ExportsInfoArtifact, GetTargetResult, ImportPhase, LibIdentOptions, Logger,
  ModuleGraph, ModuleGraphCacheArtifact, ModuleGraphConnection, ModuleGraphConnectionId,
  ModuleGraphModule, ModuleIdentifier, NormalModule, OptimizationBailoutItem,
  OptimizationBailoutReason, Plugin, RuntimeCondition, RuntimeSpec, SideEffectsStateArtifact,
  SourceType,
  concatenated_module::{
    ConcatenatedInnerModule, ConcatenatedModule, RootModuleContext, is_esm_dep_like,
  },
  ensure_cached_readable_identifier, filter_runtime, get_cached_readable_identifier, get_target,
  incremental::IncrementalPasses,
};
use rspack_error::{Result, ToStringResultToRspackResultExt};
use rspack_hook::{plugin, plugin_hook};
use rustc_hash::{FxHashMap, FxHashSet as HashSet};
use smallvec::SmallVec;

use crate::{
  dependency::ESMExportImportedSpecifierDependency,
  parser_and_generator::JavaScriptParserAndGenerator,
};

fn is_plain_export_star(
  dependency: &ESMExportImportedSpecifierDependency,
  module_graph: &ModuleGraph,
) -> bool {
  dependency.name.is_none() && dependency.get_ids(module_graph).is_empty()
}

fn can_reference_unknown_empty_commonjs_without_wrapper(
  dependency: &dyn Dependency,
  module_graph: &ModuleGraph,
) -> bool {
  if dependency.get_phase() != ImportPhase::Evaluation {
    return false;
  }

  match dependency.dependency_type() {
    // Import declarations and reexports also create their more specific dependencies. Those
    // dependencies below decide whether a binding would require the CommonJS wrapper.
    DependencyType::EsmImport | DependencyType::EsmExportImport => true,
    DependencyType::EsmExportImportedSpecifier => dependency
      .downcast_ref::<ESMExportImportedSpecifierDependency>()
      .is_some_and(|dependency| is_plain_export_star(dependency, module_graph)),
    _ => false,
  }
}

fn is_export_info_from_dependencies(
  export_info: &ExportInfoData,
  dependencies: &HashSet<DependencyId>,
) -> bool {
  if dependencies.is_empty() {
    return false;
  }
  let targets = export_info.get_max_target();
  !targets.is_empty()
    && targets.values().all(|target| {
      target
        .dependency
        .is_some_and(|dependency| dependencies.contains(&dependency))
    })
}

fn get_unknown_empty_commonjs_candidates(
  module_ids: &[ModuleIdentifier],
  module_graph: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  side_effects_state_artifact: &SideEffectsStateArtifact,
  exports_info_artifact: &ExportsInfoArtifact,
) -> IdentifierSet {
  module_ids
    .iter()
    .filter_map(|module_id| {
      let module = module_graph.module_by_identifier(module_id)?;
      // Most modules never qualify. Avoid export and incoming-edge analysis for those modules.
      if module.build_info().module_exports_accessed != Some(false)
        || !module.module_type().is_js_auto()
        || module.build_meta().esm()
        || !module.build_info().strict
      {
        return None;
      }
      let exports_info = exports_info_artifact.get_exports_info_data(module_id);
      if !matches!(
        exports_info.other_exports_info().provided(),
        Some(ExportProvided::Unknown)
      ) {
        return None;
      }
      // Replacements can inject unwalked factory bindings, e.g. DefinePlugin injecting `exports`.
      // Empty replacements only remove source, including the original strict directive.
      if module
        .build_result()
        .presentational_dependencies
        .iter()
        .any(|dependency| {
          dependency
            .as_any()
            .downcast_ref::<ConstDependency>()
            .is_some_and(|dependency| !dependency.content.is_empty())
        })
      {
        return None;
      }
      let safe_imports = module_graph
        .get_incoming_connections(module_id)
        .all(|connection| {
          // Ignore only connections that are inactive in every runtime. A namespace used by
          // another entry must still retain the wrapper, even if unused in this one.
          if !connection.is_active(
            module_graph,
            None,
            module_graph_cache,
            side_effects_state_artifact,
            exports_info_artifact,
          ) {
            return true;
          }
          let dependency = module_graph.dependency_by_id(&connection.dependency_id);
          // A star reexport does not expose the CommonJS object itself. Missing names are
          // omitted from the ESM barrel's surface during concatenation code generation.
          can_reference_unknown_empty_commonjs_without_wrapper(dependency, module_graph)
        });
      safe_imports.then_some(*module_id)
    })
    .collect()
}

fn get_ignorable_dynamic_star_export_dependencies(
  module_graph: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  safe_unknown_empty_commonjs_modules: &IdentifierSet,
  exports_info_artifact: &ExportsInfoArtifact,
) -> HashSet<DependencyId> {
  safe_unknown_empty_commonjs_modules
    .iter()
    .flat_map(|module_id| module_graph.get_incoming_connections(module_id))
    .filter_map(|connection| {
      let dependency = module_graph
        .dependency_by_id(&connection.dependency_id)
        .downcast_ref::<ESMExportImportedSpecifierDependency>()?;
      if dependency.get_phase() != ImportPhase::Evaluation
        || !is_plain_export_star(dependency, module_graph)
        || !matches!(
          dependency.get_mode(
            module_graph,
            None,
            module_graph_cache,
            exports_info_artifact,
          ),
          ExportMode::DynamicReexport(_)
        )
      {
        return None;
      }
      Some(connection.dependency_id)
    })
    .collect()
}

#[derive(Debug, Clone)]
pub struct ConcatConfiguration {
  pub root_module: ModuleIdentifier,
  runtime: Option<RuntimeSpec>,
  modules: IdentifierIndexSet,
}

impl ConcatConfiguration {
  pub fn new(root_module: ModuleIdentifier, runtime: Option<RuntimeSpec>) -> Self {
    let mut modules = IdentifierIndexSet::default();
    modules.insert(root_module);

    ConcatConfiguration {
      root_module,
      runtime,
      modules,
    }
  }

  fn add(&mut self, module: ModuleIdentifier) {
    self.modules.insert(module);
  }

  fn get_modules(&self) -> &IdentifierIndexSet {
    &self.modules
  }
}

#[plugin]
#[derive(Debug, Default)]
pub struct ModuleConcatenationPlugin;

impl ModuleConcatenationPlugin {
  async fn optimize_chunk_modules_impl(&self, compilation: &mut Compilation) -> Result<()> {
    let logger = compilation.get_logger("rspack.ModuleConcatenationPlugin");

    let start = logger.time("select relevant modules");
    let module_graph = compilation.get_module_graph();

    // filter modules that can be root
    let modules: Vec<_> = module_graph
      .module_graph_modules()
      .map(|(k, _)| *k)
      .collect();
    let safe_unknown_empty_commonjs_modules = get_unknown_empty_commonjs_candidates(
      &modules,
      module_graph,
      &compilation.module_graph_cache_artifact,
      &compilation
        .build_module_graph_artifact
        .side_effects_state_artifact,
      &compilation.exports_info_artifact,
    );
    let ignorable_dynamic_star_export_dependencies = get_ignorable_dynamic_star_export_dependencies(
      module_graph,
      &compilation.module_graph_cache_artifact,
      &safe_unknown_empty_commonjs_modules,
      &compilation.exports_info_artifact,
    );
    let res: Vec<_> = modules
      .into_par_iter()
      .map(|module_id| {
        let mut can_be_root = true;
        let mut can_be_inner = true;
        let mut bailout_reason = vec![];
        let number_of_module_chunks = compilation
          .build_chunk_graph_artifact
          .chunk_graph
          .get_number_of_module_chunks(module_id);
        let is_entry_module = compilation
          .build_chunk_graph_artifact
          .chunk_graph
          .is_entry_module(&module_id);
        let module_graph = compilation.get_module_graph();
        let m = module_graph
          .module_by_identifier(&module_id)
          .expect("should have module");
        let exports_info = compilation
          .exports_info_artifact
          .get_exports_info_data(&module_id);
        let can_concatenate_unknown_empty_commonjs =
          safe_unknown_empty_commonjs_modules.contains(&module_id);

        // Custom generators retain their own bailout checks; this exception belongs to JS only.
        let bailout = if can_concatenate_unknown_empty_commonjs
          && let Some(generator) = m.downcast_ref::<NormalModule>().and_then(|module| {
            module
              .parser_and_generator()
              .as_any()
              .downcast_ref::<JavaScriptParserAndGenerator>()
          }) {
          generator.concatenation_bailout_reason(m.as_ref(), true)
        } else {
          m.get_concatenation_bailout_reason(
            module_graph,
            &compilation.build_chunk_graph_artifact.chunk_graph,
          )
        };
        if let Some(reason) = bailout {
          bailout_reason.push(reason);
          return (false, false, module_id, bailout_reason);
        }

        if ModuleGraph::is_async(&compilation.async_modules_artifact, &module_id) {
          bailout_reason.push("Module is async".into());
          return (false, false, module_id, bailout_reason);
        }

        if !m.build_info().strict {
          bailout_reason.push("Module is not in strict mode".into());
          return (false, false, module_id, bailout_reason);
        }
        if number_of_module_chunks == 0 {
          bailout_reason.push("Module is not in any chunk".into());
          return (false, false, module_id, bailout_reason);
        }

        if can_concatenate_unknown_empty_commonjs {
          // Unknown CommonJS exports cannot provide the root's export surface.
          can_be_root = false;
        }

        let relevant_exports = exports_info.get_relevant_exports(None);
        let mut unknown_exports = None;
        let mut unknown_provided_exports = None;
        for export_info in relevant_exports {
          if export_info.is_reexport()
            && !matches!(
              get_target(
                export_info,
                module_graph,
                &compilation.exports_info_artifact,
                &|_| true,
              ),
              Some(GetTargetResult::Target(_))
            )
            && !is_export_info_from_dependencies(
              export_info,
              &ignorable_dynamic_star_export_dependencies,
            )
          {
            unknown_exports.get_or_insert_with(Vec::new).push({
              let name = export_info
                .name()
                .map_or("other exports".to_string(), |name| name.to_string());
              format!("{} : {}", name, export_info.get_used_info())
            });
          }
          // Code generation omits missing star exports from the validated empty targets.
          // Other unknown exports still need runtime checks and cannot provide a root surface.
          if !matches!(export_info.provided(), Some(ExportProvided::Provided))
            && !is_export_info_from_dependencies(
              export_info,
              &ignorable_dynamic_star_export_dependencies,
            )
          {
            unknown_provided_exports.get_or_insert_with(Vec::new).push({
              let name = export_info
                .name()
                .map_or("other exports".to_string(), |name| name.to_string());
              format!(
                "{} : {} and {}",
                name,
                export_info.get_provided_info(),
                export_info.get_used_info(),
              )
            });
          }
        }

        if let Some(unknown_exports) = unknown_exports {
          let cur_bailout_reason = unknown_exports.join(", ");
          bailout_reason.push(
            format!("Reexports in this module do not have a static target ({cur_bailout_reason})")
              .into(),
          );

          return (false, false, module_id, bailout_reason);
        }
        if let Some(unknown_provided_exports) = unknown_provided_exports {
          let cur_bailout_reason = unknown_provided_exports.join(", ");
          bailout_reason
            .push(format!("List of module exports is dynamic ({cur_bailout_reason})").into());
          can_be_root = false;
        }

        if is_entry_module {
          can_be_inner = false;
          bailout_reason.push("Module is an entry point".into());
        }

        if compilation.options.experiments.defer_import
          && module_graph.is_deferred(&compilation.imported_by_defer_modules_artifact, &module_id)
        {
          bailout_reason.push("Module is deferred".into());
          can_be_inner = false;
        }

        (can_be_root, can_be_inner, module_id, bailout_reason)
      })
      .collect();

    let module_graph = compilation.get_module_graph_mut();

    let mut nodes = Vec::with_capacity(res.len());
    let mut reasons = IdentifierMap::default();
    for (can_be_root, can_be_inner, id, bailout_reasons) in res {
      if can_be_root || can_be_inner {
        nodes.push(topological::Node {
          id,
          can_be_root,
          can_be_inner,
        });
      }
      for reason in bailout_reasons {
        module_graph
          .get_optimization_bailout_mut(&id)
          .push(OptimizationBailoutItem::Message(format!(
            "ModuleConcatenation bailout: {reason}"
          )));
        if !can_be_inner {
          reasons.insert(id, Arc::new(reason));
        }
      }
    }
    nodes.sort_unstable_by_key(|node| node.id);
    logger.time_end(start);
    let start = logger.time("find modules to concatenate");
    let batch = topological::plan(
      compilation,
      &nodes,
      &ignorable_dynamic_star_export_dependencies,
    );
    logger.time_end(start);

    bailout::record(compilation, &nodes, &batch, &reasons);

    let mut readable_identifier_modules = IdentifierSet::default();
    for config in &batch {
      readable_identifier_modules.extend(config.get_modules().iter().copied());
    }
    let module_graph = compilation.get_module_graph();
    let module_static_cache = &compilation.module_static_cache;
    let compilation_context = &compilation.options.context;
    readable_identifier_modules
      .into_par_iter()
      .for_each(|module_id| {
        ensure_cached_readable_identifier(
          &module_id,
          module_graph,
          module_static_cache,
          compilation_context,
        );
      });

    let new_modules = rspack_parallel::scope::<_, Result<_>>(|token| {
      batch.into_iter().for_each(|config| {
        let s = unsafe { token.used(&*compilation) };
        s.spawn(move |compilation| async move {
          let modules_set = config.get_modules();
          let new_module = create_concatenated_module(compilation, &config).await?;
          let connections = prepare_concatenated_module_connections(
            compilation,
            &config.root_module,
            modules_set,
            |m, con, dep| {
              con.original_module_identifier.as_ref() == Some(m)
                && !(is_esm_dep_like(dep) && modules_set.contains(con.module_identifier()))
            },
          );
          let (root_outgoings, root_incomings) = prepare_concatenated_root_module_connections(
            compilation,
            &config.root_module,
            |m, c, dep| {
              let other_module = if c.module_identifier() == m {
                c.original_module_identifier
              } else {
                Some(*c.module_identifier())
              };
              let inner_connection = is_esm_dep_like(dep)
                && if let Some(other_module) = other_module {
                  modules_set.contains(&other_module)
                } else {
                  false
                };
              !inner_connection
            },
          );
          Ok((
            new_module,
            connections,
            root_outgoings,
            root_incomings,
            config,
          ))
        });
      });
    })
    .await
    .into_iter()
    .map(|r| r.to_rspack_result())
    .collect::<Result<Vec<_>>>()?;

    let mut copy_connection_tasks = vec![];
    let mut set_original_mid_tasks = vec![];
    let mut set_mid_tasks = vec![];
    let mut add_connection_tasks = vec![];
    let mut remove_connection_tasks = vec![];

    for res in new_modules {
      let (new_module, outgoings, root_outgoings, root_incomings, config) = res?;
      let new_module_id = new_module.identifier();
      let root_module_id = config.root_module;
      add_concatenated_module(compilation, new_module, config);

      if !outgoings.is_empty() {
        copy_connection_tasks.push((new_module_id, outgoings));
      }
      for connection in &root_outgoings {
        set_original_mid_tasks.push((*connection, new_module_id));
      }
      for connection in root_incomings.iter() {
        set_mid_tasks.push((*connection, new_module_id));
      }
      add_connection_tasks.push((
        new_module_id,
        root_outgoings.clone(),
        root_incomings.clone(),
      ));
      remove_connection_tasks.push((root_module_id, root_outgoings, root_incomings));
    }

    let module_graph = compilation.get_module_graph_mut();
    module_graph.batch_set_connections_original_module(set_original_mid_tasks);
    module_graph.batch_set_connections_module(set_mid_tasks);
    module_graph.batch_add_connections(add_connection_tasks);
    module_graph.batch_remove_connections(remove_connection_tasks);
    // Copy after moving root connections so references to another concatenated
    // root already point to its replacement. Inner modules may occur in multiple
    // groups, so their original connections must remain available to every copy.
    for (new_module_id, connection_ids) in copy_connection_tasks {
      module_graph.batch_copy_connections(new_module_id, connection_ids);
    }

    Ok(())
  }
}

#[plugin_hook(CompilationOptimizeChunkModules for ModuleConcatenationPlugin)]
async fn optimize_chunk_modules(&self, compilation: &mut Compilation) -> Result<Option<bool>> {
  if let Some(diagnostic) = compilation.incremental.disable_passes(
    IncrementalPasses::MODULES_HASHES
    | IncrementalPasses::MODULE_IDS
    | IncrementalPasses::CHUNK_IDS
    | IncrementalPasses::CHUNKS_RUNTIME_REQUIREMENTS
    | IncrementalPasses::CHUNKS_HASHES,
    "ModuleConcatenationPlugin (optimization.concatenateModules = true)",
    "it requires calculating the modules that can be concatenated based on all the modules, which is a global effect",
  ) && let Some(diagnostic) = diagnostic {
      compilation.push_diagnostic(diagnostic);
  }

  self.optimize_chunk_modules_impl(compilation).await?;

  Ok(None)
}

impl Plugin for ModuleConcatenationPlugin {
  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx
      .compilation_hooks
      .optimize_chunk_modules
      .tap(optimize_chunk_modules::new(self));
    Ok(())
  }
}

async fn create_concatenated_module(
  compilation: &Compilation,
  config: &ConcatConfiguration,
) -> Result<BoxModule> {
  let module_graph = compilation.get_module_graph();
  let root_module_id = config.root_module;
  let modules_set = config.get_modules();

  let root_module = module_graph
    .module_by_identifier(&root_module_id)
    .expect("should have module");

  let root_module_ctxt = RootModuleContext {
    id: root_module_id,
    readable_identifier: get_cached_readable_identifier(
      &root_module_id,
      module_graph,
      &compilation.module_static_cache,
      &compilation.options.context,
    ),
    name_for_condition: root_module.name_for_condition(),
    lib_indent: root_module
      .lib_ident(LibIdentOptions {
        context: compilation.options.context.as_str(),
      })
      .map(|id| id.to_string()),
    layer: root_module.get_layer().cloned(),
    resolve_options: root_module.get_resolve_options(&compilation.options.module),
    context: Some(compilation.options.context.clone()),
    side_effect_connection_state: root_module.get_side_effects_connection_state(
      module_graph,
      &compilation.module_graph_cache_artifact,
      &compilation
        .build_module_graph_artifact
        .side_effects_state_artifact,
      &mut SsoHashSet::default(),
      &mut IdentifierMap::default(),
    ),
    factory_meta: root_module.factory_meta().into(),
  };
  let modules = modules_set
    .iter()
    .map(|id| {
      let module = module_graph
        .module_by_identifier(id)
        .unwrap_or_else(|| panic!("should have module {id}"));

      ConcatenatedInnerModule {
        id: *id,
        size: module.size(Some(&rspack_core::SourceType::JavaScript)),
        shorten_id: get_cached_readable_identifier(
          id,
          module_graph,
          &compilation.module_static_cache,
          &compilation.options.context,
        ),
      }
    })
    .collect::<Vec<_>>();
  let mut new_module = BoxModule::new(Box::from(ConcatenatedModule::create(
    root_module_ctxt,
    modules,
    Some(rspack_hash::HashFunction::Xxhash64),
    config.runtime.clone(),
    compilation,
  )));
  let build_result = new_module
    .build(
      Arc::new(rspack_core::BuildContext {
        compiler_id: compilation.compiler_id(),
        compilation_id: compilation.id(),
        resolver_factory: compilation.resolver_factory.clone(),
        module_executor: None,
        plugin_driver: compilation.plugin_driver.clone(),
        compiler_options: compilation.options.clone(),
        loader_cache: compilation.loader_cache(),
        loader_build_dependencies_cache: compilation.loader_build_dependencies_cache(),
        loader_cache_counters: compilation.loader_cache_counters(),
        // Concatenated modules do not parse source or read value cache versions.
        value_cache_versions: Default::default(),
        file_system_info: compilation.file_system_info.clone(),
        fs: compilation.input_filesystem.clone(),
        runtime_template: compilation.runtime_template.create_module_code_template(),
      }),
      Some(compilation),
    )
    .await?;
  new_module = build_result;

  Ok(new_module)
}

fn prepare_concatenated_module_connections<F>(
  compilation: &Compilation,
  root_module: &ModuleIdentifier,
  modules_set: &IdentifierIndexSet,
  filter_connection: F,
) -> Vec<ModuleGraphConnectionId>
where
  F: Fn(&ModuleIdentifier, &ModuleGraphConnection, &dyn Dependency) -> bool + Sync,
{
  let mg = compilation.get_module_graph();

  modules_set
    .par_iter()
    .filter(|m| *m != root_module)
    .flat_map_iter(|m| {
      let filter_connection = &filter_connection;
      mg.module_graph_module_by_identifier(m)
        .expect("should have mgm")
        .outgoing_connections()
        .iter()
        .filter_map(move |connection_id| {
          let connection = mg
            .connection_by_id(connection_id)
            .expect("should have connection");
          let dep = mg.dependency_by_id(&connection.dependency_id);
          filter_connection(m, connection, dep).then_some(*connection_id)
        })
    })
    .collect()
}

fn prepare_concatenated_root_module_connections<F>(
  compilation: &Compilation,
  root_module_id: &ModuleIdentifier,
  filter_connection: F,
) -> (Vec<ModuleGraphConnectionId>, Vec<ModuleGraphConnectionId>)
where
  F: Fn(&ModuleIdentifier, &ModuleGraphConnection, &dyn Dependency) -> bool,
{
  let mg = compilation.get_module_graph();
  let mut outgoings = vec![];
  let old_mgm_connections = mg
    .module_graph_module_by_identifier(root_module_id)
    .expect("should have mgm")
    .outgoing_connections();

  for connection_id in old_mgm_connections {
    let connection = mg
      .connection_by_id(connection_id)
      .expect("should have connection");

    let dep = mg.dependency_by_id(&connection.dependency_id);
    if filter_connection(root_module_id, connection, dep) {
      outgoings.push(*connection_id);
    }
  }

  let mut incomings = vec![];
  let incoming_connections = mg
    .module_graph_module_by_identifier(root_module_id)
    .expect("should have mgm")
    .incoming_connections();

  for connection_id in incoming_connections {
    let connection = mg
      .connection_by_id(connection_id)
      .expect("should have connection");
    let dependency = mg.dependency_by_id(&connection.dependency_id);
    if filter_connection(root_module_id, connection, dependency) {
      incomings.push(*connection_id);
    }
  }

  (outgoings, incomings)
}

fn add_concatenated_module(
  compilation: &mut Compilation,
  new_module: BoxModule,
  config: ConcatConfiguration,
) {
  let root_module_id = config.root_module;
  let modules_set = config.get_modules();

  let module_graph = compilation.get_module_graph();
  let box_module = module_graph
    .module_by_identifier(&root_module_id)
    .expect("should have module");
  let root_module_source_types = box_module.source_types(module_graph);
  let has_root_module_non_js_source_types = root_module_source_types
    .iter()
    .any(|source_type| !matches!(source_type, SourceType::JavaScript));

  let mut chunk_graph = std::mem::take(&mut compilation.build_chunk_graph_artifact.chunk_graph);
  let module_graph = compilation.get_module_graph_mut();

  let module_graph_module = ModuleGraphModule::new(new_module.identifier());
  module_graph.add_module_graph_module(module_graph_module);
  ModuleGraph::clone_module_attributes(compilation, &root_module_id, &new_module.identifier());
  // integrate

  let module_graph = compilation.get_module_graph_mut();
  let root_chunks = chunk_graph.get_module_chunks(root_module_id).clone();

  for m in modules_set.iter() {
    if *m == root_module_id {
      continue;
    }
    let module = module_graph
      .module_by_identifier(m)
      .expect("should exist module");
    // TODO: optimize asset module https://github.com/webpack/webpack/pull/15515/files
    for chunk_ukey in &root_chunks {
      let source_types =
        chunk_graph.get_chunk_module_source_types(chunk_ukey, module, module_graph);

      if source_types.len() == 1 && source_types.contains(&SourceType::JavaScript) {
        chunk_graph.disconnect_chunk_and_module(chunk_ukey, *m);
      } else {
        let new_source_types = source_types
          .into_iter()
          .filter(|source_type| !matches!(source_type, SourceType::JavaScript))
          .collect();
        chunk_graph.set_chunk_modules_source_types(chunk_ukey, *m, new_source_types)
      }
    }
  }

  // If the root module also emits non-JavaScript outputs (such as asset or CSS),
  // keep it connected to its chunks for those remaining source types because
  // ConcatenatedModule only emits JavaScript.
  if has_root_module_non_js_source_types {
    chunk_graph.replace_module(&root_module_id, &new_module.identifier());
    chunk_graph.add_module(root_module_id);
    for chunk_ukey in chunk_graph
      .get_module_chunks(new_module.identifier())
      .clone()
    {
      let module = module_graph
        .module_by_identifier(&root_module_id)
        .expect("should exist module");

      let source_types =
        chunk_graph.get_chunk_module_source_types(&chunk_ukey, module, module_graph);
      let new_source_types = source_types
        .iter()
        .filter(|source_type| !matches!(source_type, SourceType::JavaScript))
        .copied()
        .collect::<HashSet<_>>();
      if !new_source_types.is_empty() {
        chunk_graph.set_chunk_modules_source_types(&chunk_ukey, root_module_id, new_source_types);
        chunk_graph.connect_chunk_and_module(chunk_ukey, root_module_id);
      }
    }
  } else {
    chunk_graph.replace_module(&root_module_id, &new_module.identifier());
  }

  module_graph.add_module(new_module.finish());
  compilation.build_chunk_graph_artifact.chunk_graph = chunk_graph;
}
