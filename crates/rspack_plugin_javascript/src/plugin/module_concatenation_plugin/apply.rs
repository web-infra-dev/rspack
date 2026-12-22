//! Build replacements against an immutable graph, then rewire them in a batch.
use rayon::prelude::*;
use rspack_collections::{IdentifierMap, SsoHashSet};
use rspack_core::{
  BoxModule, Compilation, LibIdentOptions, ModuleGraph, ModuleGraphConnectionId, ModuleGraphModule,
  ModuleIdentifier, SourceType,
  concatenated_module::{
    ConcatenatedInnerModule, ConcatenatedModule, RootModuleContext, is_esm_dep_like,
  },
  ensure_cached_readable_identifier, get_cached_readable_identifier,
};
use smallvec::SmallVec;

use super::{ConcatConfiguration, selection::Node};

pub(super) fn prewarm_readable_identifiers(compilation: &Compilation, nodes: &[Node]) {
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
  root_connections: RootConnectionMove,
  config: ConcatConfiguration,
}

struct RootConnectionMove {
  root: ModuleIdentifier,
  replacement: ModuleIdentifier,
  outgoing: SmallVec<[ModuleGraphConnectionId; 2]>,
  incoming: SmallVec<[ModuleGraphConnectionId; 2]>,
}

pub(super) fn apply_groups(compilation: &mut Compilation, groups: Vec<ConcatConfiguration>) {
  // Prepare against the original graph in group order. Only the second
  // pass mutates the graph, after all references have been inspected.
  let prepared = groups
    .into_par_iter()
    .map(|group| prepare_group(compilation, group))
    .collect();
  integrate_groups(compilation, prepared);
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

fn integrate_groups(compilation: &mut Compilation, prepared: Vec<PreparedGroup>) {
  let mut copies = Vec::new();
  let mut moves = Vec::with_capacity(prepared.len());
  for PreparedGroup {
    module,
    inner_outgoing,
    root_connections,
    config,
  } in prepared
  {
    add_concatenated_module(compilation, module, config);
    if !inner_outgoing.is_empty() {
      copies.push((root_connections.replacement, inner_outgoing));
    }
    moves.push(root_connections);
  }

  // All four updates borrow the same connection IDs. Preserve the order of
  // endpoint changes and adjacency changes, including edges between roots.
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
  module_graph.batch_add_connections(
    moves
      .iter()
      .map(|m| (m.replacement, &m.outgoing, &m.incoming)),
  );
  module_graph.batch_remove_connections(moves.iter().map(|m| (m.root, &m.outgoing, &m.incoming)));
  // Copy after moving root connections so references to another concatenated
  // root already point to its replacement. Inner modules may occur in multiple
  // groups, so their original connections must remain available to every copy.
  for (new_module_identifier, connection_ids) in copies {
    module_graph.batch_copy_connections(new_module_identifier, connection_ids);
  }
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
    let dep = graph.dependency_by_id(&edge.dependency_id);
    !(is_esm_dep_like(dep) && other.is_some_and(|id| group.modules.contains(&id)))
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
    for chunk in &root_chunks {
      chunk_graph.remove_chunk_module_source_type(
        chunk,
        module,
        module_graph,
        SourceType::JavaScript,
      );
    }
  }

  // If the root module also emits non-JavaScript outputs (such as asset or CSS),
  // keep it connected to its chunks for those remaining source types because
  // ConcatenatedModule only emits JavaScript.
  chunk_graph.replace_module(&root_module_identifier, &new_module.identifier());
  if has_root_module_non_js_source_types {
    chunk_graph.add_module(root_module_identifier);
    let root = module_graph
      .module_by_identifier(&root_module_identifier)
      .expect("root module");
    for chunk in &root_chunks {
      let mut remaining = chunk_graph.get_chunk_module_source_types(chunk, root, module_graph);
      remaining.remove(&SourceType::JavaScript);
      if !remaining.is_empty() {
        chunk_graph.set_chunk_modules_source_types(chunk, root_module_identifier, remaining);
        chunk_graph.connect_chunk_and_module(*chunk, root_module_identifier);
      }
    }
  }

  module_graph.add_module(new_module.finish());
  compilation.build_chunk_graph_artifact.chunk_graph = chunk_graph;
}
