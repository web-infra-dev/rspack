//! Build replacements against an immutable graph, then rewire them in a batch.
use std::sync::Arc;

use rayon::prelude::*;
use rspack_collections::{IdentifierMap, SsoHashSet};
use rspack_core::{
  BoxModule, Compilation, LibIdentOptions, ModuleGraph, ModuleGraphConnectionId, ModuleGraphModule,
  SourceType,
  concatenated_module::{
    ConcatenatedInnerModule, ConcatenatedModule, RootModuleContext, is_esm_dep_like,
  },
  ensure_cached_readable_identifier, get_cached_readable_identifier,
};
use rspack_error::{Result, ToStringResultToRspackResultExt};
use rustc_hash::FxHashSet as HashSet;

use super::{ConcatConfiguration, selection::Node};

pub(super) fn prewarm_names(compilation: &Compilation, nodes: &[Node]) {
  let module_graph = compilation.get_module_graph();
  let module_static_cache = &compilation.module_static_cache;
  let compilation_context = &compilation.options.context;
  nodes
    .par_iter()
    .filter(|node| node.grouped)
    .for_each(|node| {
      ensure_cached_readable_identifier(
        &node.id,
        module_graph,
        module_static_cache,
        compilation_context,
      );
    });
}

struct PreparedGroup {
  module: BoxModule,
  inner_outgoing: Vec<ModuleGraphConnectionId>,
  root_outgoing: Vec<ModuleGraphConnectionId>,
  root_incoming: Vec<ModuleGraphConnectionId>,
  config: ConcatConfiguration,
}

pub(super) async fn apply_groups(
  compilation: &mut Compilation,
  groups: Vec<ConcatConfiguration>,
) -> Result<()> {
  let prepared = rspack_parallel::scope::<_, Result<PreparedGroup>>(|token| {
    for config in groups {
      // SAFETY: the scope is awaited before we mutate the compilation.
      // Each task only borrows the original graph and owns its configuration.
      let scope = unsafe { token.used(&*compilation) };
      scope.spawn(move |compilation| prepare_group(compilation, config));
    }
  })
  .await
  .into_iter()
  .map(|task| task.to_rspack_result())
  .collect::<Result<Vec<_>>>()?;
  integrate_groups(compilation, prepared)
}

async fn prepare_group(
  compilation: &Compilation,
  config: ConcatConfiguration,
) -> Result<PreparedGroup> {
  let module = create_concatenated_module(compilation, &config).await?;
  let graph = compilation.get_module_graph();
  let inner_outgoing = inner_connections_to_copy(graph, &config);
  let (root_outgoing, root_incoming) = root_connections_to_move(graph, &config);
  Ok(PreparedGroup {
    module,
    inner_outgoing,
    root_outgoing,
    root_incoming,
    config,
  })
}

fn integrate_groups(
  compilation: &mut Compilation,
  prepared: Vec<Result<PreparedGroup>>,
) -> Result<()> {
  let mut copy_connection_tasks = vec![];
  let mut redirect_origins = vec![];
  let mut redirect_targets = vec![];
  let mut add_connection_tasks = Vec::with_capacity(prepared.len());
  let mut remove_connection_tasks = Vec::with_capacity(prepared.len());

  for result in prepared {
    let PreparedGroup {
      module,
      inner_outgoing,
      root_outgoing,
      root_incoming,
      config,
    } = result?;
    let new_module_identifier = module.identifier();
    let root_module_identifier = config.root_module;
    add_concatenated_module(compilation, module, config);

    if !inner_outgoing.is_empty() {
      copy_connection_tasks.push((new_module_identifier, inner_outgoing));
    }
    for connection in &root_outgoing {
      redirect_origins.push((*connection, new_module_identifier));
    }
    for connection in root_incoming.iter() {
      redirect_targets.push((*connection, new_module_identifier));
    }
    add_connection_tasks.push((
      new_module_identifier,
      root_outgoing.clone(),
      root_incoming.clone(),
    ));
    remove_connection_tasks.push((root_module_identifier, root_outgoing, root_incoming));
  }

  let module_graph = compilation.get_module_graph_mut();
  module_graph.batch_set_connections_original_module(redirect_origins);
  module_graph.batch_set_connections_module(redirect_targets);
  module_graph.batch_add_connections(add_connection_tasks);
  module_graph.batch_remove_connections(remove_connection_tasks);
  // Copy after moving root connections so references to another concatenated
  // root already point to its replacement. Inner modules may occur in multiple
  // groups, so their original connections must remain available to every copy.
  for (new_module_identifier, connection_ids) in copy_connection_tasks {
    module_graph.batch_copy_connections(new_module_identifier, connection_ids);
  }

  Ok(())
}

async fn create_concatenated_module(
  compilation: &Compilation,
  config: &ConcatConfiguration,
) -> Result<BoxModule> {
  let module_graph = compilation.get_module_graph();
  let root_module_identifier = config.root_module;
  let modules_set = &config.modules;

  let root_module = module_graph
    .module_by_identifier(&root_module_identifier)
    .expect("should have module");

  let root_module_ctxt = RootModuleContext {
    id: root_module_identifier,
    readable_identifier: get_cached_readable_identifier(
      &root_module_identifier,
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
  let new_module = BoxModule::new(Box::from(ConcatenatedModule::create(
    root_module_ctxt,
    modules,
    Some(rspack_hash::HashFunction::Xxhash64),
    config.runtime.clone(),
    compilation,
  )));
  new_module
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
    .await
}

// Keep connections from inner modules to the outside. The original inner
// modules can still be used in other chunks, so copy these connections.
fn inner_connections_to_copy(
  graph: &ModuleGraph,
  group: &ConcatConfiguration,
) -> Vec<ModuleGraphConnectionId> {
  group
    .modules
    .par_iter()
    .filter(|&&id| id != group.root_module)
    .flat_map_iter(|id| {
      graph
        .module_graph_module_by_identifier(id)
        .expect("inner module")
        .outgoing_connections()
        .iter()
        .filter_map(move |key| {
          let edge = graph.connection_by_id(key).expect("outgoing connection");
          let dep = graph.dependency_by_id(&edge.dependency_id);
          let internal = is_esm_dep_like(dep) && group.modules.contains(edge.module_identifier());
          (edge.original_module_identifier == Some(*id) && !internal).then_some(*key)
        })
    })
    .collect()
}

// The concatenated module replaces the root in every chunk. Redirect both
// directions of the root's connections, except ESM edges inside the group.
fn root_connections_to_move(
  graph: &ModuleGraph,
  group: &ConcatConfiguration,
) -> (Vec<ModuleGraphConnectionId>, Vec<ModuleGraphConnectionId>) {
  let root = graph
    .module_graph_module_by_identifier(&group.root_module)
    .expect("root module");
  let external = |key: &ModuleGraphConnectionId| {
    let edge = graph.connection_by_id(key).expect("root connection");
    let other = if *edge.module_identifier() == group.root_module {
      edge.original_module_identifier
    } else {
      Some(*edge.module_identifier())
    };
    let dep = graph.dependency_by_id(&edge.dependency_id);
    !(is_esm_dep_like(dep) && other.is_some_and(|id| group.modules.contains(&id)))
  };
  (
    root
      .outgoing_connections()
      .iter()
      .copied()
      .filter(external)
      .collect(),
    root
      .incoming_connections()
      .iter()
      .copied()
      .filter(external)
      .collect(),
  )
}

fn add_concatenated_module(
  compilation: &mut Compilation,
  new_module: BoxModule,
  config: ConcatConfiguration,
) {
  let root_module_identifier = config.root_module;
  let modules_set = &config.modules;

  let module_graph = compilation.get_module_graph();
  let box_module = module_graph
    .module_by_identifier(&root_module_identifier)
    .expect("should have module");
  let root_module_source_types = box_module.source_types(module_graph);
  let has_root_module_non_js_source_types = root_module_source_types
    .iter()
    .any(|source_type| !matches!(source_type, SourceType::JavaScript));

  let mut chunk_graph = std::mem::take(&mut compilation.build_chunk_graph_artifact.chunk_graph);
  let module_graph = compilation.get_module_graph_mut();

  let module_graph_module = ModuleGraphModule::new(new_module.identifier());
  module_graph.add_module_graph_module(module_graph_module);
  ModuleGraph::clone_module_attributes(
    compilation,
    &root_module_identifier,
    &new_module.identifier(),
  );

  let module_graph = compilation.get_module_graph_mut();
  let root_chunks = chunk_graph
    .get_module_chunks(root_module_identifier)
    .clone();

  for m in modules_set.iter() {
    if *m == root_module_identifier {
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
    chunk_graph.replace_module(&root_module_identifier, &new_module.identifier());
    chunk_graph.add_module(root_module_identifier);
    for chunk_ukey in chunk_graph
      .get_module_chunks(new_module.identifier())
      .clone()
    {
      let module = module_graph
        .module_by_identifier(&root_module_identifier)
        .expect("should exist module");

      let source_types =
        chunk_graph.get_chunk_module_source_types(&chunk_ukey, module, module_graph);
      let new_source_types = source_types
        .iter()
        .filter(|source_type| !matches!(source_type, SourceType::JavaScript))
        .copied()
        .collect::<HashSet<_>>();
      if !new_source_types.is_empty() {
        chunk_graph.set_chunk_modules_source_types(
          &chunk_ukey,
          root_module_identifier,
          new_source_types,
        );
        chunk_graph.connect_chunk_and_module(chunk_ukey, root_module_identifier);
      }
    }
  } else {
    chunk_graph.replace_module(&root_module_identifier, &new_module.identifier());
  }

  module_graph.add_module(new_module.finish());
  compilation.build_chunk_graph_artifact.chunk_graph = chunk_graph;
}
