//! Build replacements against an immutable graph, then rewire them in a batch.
use rayon::prelude::*;
use rspack_collections::{IdentifierMap, SsoHashSet};
use rspack_core::{
  BoxModule, Compilation, CompilationLogger, LibIdentOptions, Logger, ModuleGraph,
  ModuleGraphConnectionId, ModuleGraphModule, ModuleIdentifier, SourceType,
  concatenated_module::{
    ConcatenatedInnerModule, ConcatenatedModule, RootModuleContext, is_esm_dep_like,
  },
  get_cached_readable_identifier,
};
use smallvec::SmallVec;

use super::ConcatConfiguration;

struct PreparedGroup {
  module: BoxModule,
  inner_outgoing: Vec<ModuleGraphConnectionId>,
  root_connections: RootConnectionMove,
  config: ConcatConfiguration,
}

struct RootConnectionMove {
  root: ModuleIdentifier,
  replacement: ModuleIdentifier,
  outgoing: SmallVec<[ModuleGraphConnectionId; 2]>,
  incoming: SmallVec<[ModuleGraphConnectionId; 2]>,
}

pub(super) fn apply_groups(
  compilation: &mut Compilation,
  groups: Vec<ConcatConfiguration>,
  logger: &CompilationLogger,
) {
  // Prepare against the original graph in group order. Only the second
  // pass mutates the graph, after all references have been inspected.
  let start = logger.time("prepare concatenated modules");
  let prepared = groups
    .into_par_iter()
    .map(|group| prepare_group(compilation, group))
    .collect();
  logger.time_end(start);

  integrate_groups(compilation, prepared, logger);
}

fn prepare_group(compilation: &Compilation, mut config: ConcatConfiguration) -> PreparedGroup {
  let module = create_concatenated_module(compilation, &mut config);
  let graph = compilation.get_module_graph();
  let inner_outgoing = inner_connections_to_copy(graph, &config);
  let root_connections = root_connections_to_move(graph, &config, module.identifier());
  PreparedGroup {
    module,
    inner_outgoing,
    root_connections,
    config,
  }
}

fn integrate_groups(
  compilation: &mut Compilation,
  prepared: Vec<PreparedGroup>,
  logger: &CompilationLogger,
) {
  let start = logger.time("register concatenated modules");
  let mut copies = Vec::new();
  let mut moves = Vec::with_capacity(prepared.len());
  let mut chunks = Vec::with_capacity(prepared.len());
  for PreparedGroup {
    module,
    inner_outgoing,
    root_connections,
    config,
  } in prepared
  {
    let replacement = root_connections.replacement;
    compilation
      .get_module_graph_mut()
      .add_module_graph_module(ModuleGraphModule::new(replacement));
    ModuleGraph::clone_module_attributes(compilation, &config.root_module, &replacement);
    chunks.push((replacement, config));
    compilation
      .get_module_graph_mut()
      .add_module(module.finish());
    if !inner_outgoing.is_empty() {
      copies.push((replacement, inner_outgoing));
    }
    moves.push(root_connections);
  }
  logger.time_end(start);

  let start = logger.time("update module and chunk graphs");
  // Source types can depend on incoming connections. Update the chunks
  // before redirecting those connections to the concatenated modules.
  let cg = &mut compilation.build_chunk_graph_artifact.chunk_graph;
  let module_graph = compilation.build_module_graph_artifact.get_module_graph();
  for (new, config) in chunks {
    let root = config.root_module;
    let keys = cg.get_module_chunks(root).clone();
    cg.replace_module(&root, &new);
    for &id in &config.modules {
      let module = module_graph
        .module_by_identifier(&id)
        .expect("should have module");
      for &key in &keys {
        let mut sources = cg.get_chunk_module_source_types(&key, module, module_graph);
        sources.remove(&SourceType::JavaScript);
        if sources.is_empty() {
          if id != root {
            cg.disconnect_chunk_and_module(&key, id);
          }
        } else {
          cg.set_chunk_modules_source_types(&key, id, sources);
          if id == root {
            cg.connect_chunk_and_module(key, id);
          }
        }
      }
    }
  }

  let module_graph = compilation.get_module_graph_mut();
  module_graph.batch_set_connections_original_module(
    moves
      .iter()
      .flat_map(|m| m.outgoing.iter().map(move |&id| (id, m.replacement))),
  );
  module_graph.batch_set_connections_module(
    moves
      .iter()
      .flat_map(|m| m.incoming.iter().map(move |&id| (id, m.replacement))),
  );
  module_graph.batch_move_connections(
    moves
      .iter()
      .map(|m| (m.root, m.replacement, &m.outgoing, &m.incoming)),
  );
  // Copies must point to the final targets, including other replaced roots.
  module_graph.copy_connections_for_groups(copies);
  logger.time_end(start);
}

fn create_concatenated_module(
  compilation: &Compilation,
  config: &mut ConcatConfiguration,
) -> BoxModule {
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
        size: module.size(Some(&SourceType::JavaScript)),
        shorten_id: get_cached_readable_identifier(
          id,
          module_graph,
          &compilation.module_static_cache,
          &compilation.options.context,
        ),
      }
    })
    .collect::<Vec<_>>();
  Box::new(ConcatenatedModule::create(
    root_module_ctxt,
    modules,
    Some(rspack_hash::HashFunction::Xxhash64),
    config.runtime.take(),
    compilation,
  ))
  .build_from_modules(compilation, modules_set)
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
    .with_min_len(64)
    .filter(|&&id| id != group.root_module)
    .flat_map_iter(|id| {
      graph
        .module_graph_module_by_identifier(id)
        .expect("inner module")
        .outgoing_connections()
        .iter()
        .filter_map(move |key| {
          let edge = graph.connection_by_id(key).expect("outgoing connection");
          let internal = group.modules.contains(edge.module_identifier())
            && is_esm_dep_like(graph.dependency_by_id(&edge.dependency_id));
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
  replacement: ModuleIdentifier,
) -> RootConnectionMove {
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
    !(other.is_some_and(|id| group.modules.contains(&id))
      && is_esm_dep_like(graph.dependency_by_id(&edge.dependency_id)))
  };
  RootConnectionMove {
    root: group.root_module,
    replacement,
    outgoing: root
      .outgoing_connections()
      .iter()
      .copied()
      .filter(external)
      .collect(),
    incoming: root
      .incoming_connections()
      .iter()
      .copied()
      .filter(external)
      .collect(),
  }
}
