//! Build replacements against an immutable graph, then rewire them in a batch.
use rayon::prelude::*;
use rspack_collections::{IdentifierIndexSet, IdentifierMap, SsoHashSet};
use rspack_core::{
  BoxModule, ChunkGraph, ChunkUkey, Compilation, CompilationLogger, LibIdentOptions, Logger,
  ModuleGraph, ModuleGraphConnectionId, ModuleGraphModule, ModuleIdentifier, SourceType,
  concatenated_module::{ConcatenatedModule, RootModuleContext, is_esm_dep_like},
  get_cached_readable_identifier,
};
use rustc_hash::FxHashSet as HashSet;
use smallvec::SmallVec;

use super::ConcatConfiguration;

struct PreparedReplacement {
  module: BoxModule,
  inner_outgoing: Vec<ModuleGraphConnectionId>,
  root_connections: RootConnectionUpdate,
  chunks: ChunkMembershipUpdate,
}

struct RootConnectionUpdate {
  root: ModuleIdentifier,
  replacement: ModuleIdentifier,
  outgoing: SmallVec<[ModuleGraphConnectionId; 2]>,
  incoming: SmallVec<[ModuleGraphConnectionId; 2]>,
}

pub(super) fn apply_group_replacements(
  compilation: &mut Compilation,
  groups: Vec<ConcatConfiguration>,
  logger: &CompilationLogger,
) {
  // Prepare against the original graph in group order. Only the second
  // pass mutates the graph, after all references have been inspected.
  let start = logger.time("prepare replacements");
  let mut prepared: Vec<_> = groups
    .into_par_iter()
    .map(|group| prepare_replacement(compilation, group))
    .collect();

  resolve_local_aliases(&mut prepared);
  logger.time_end(start);

  register_and_rewire_groups(compilation, prepared, logger);
}

struct ChunkMembershipUpdate {
  root: ModuleIdentifier,
  replacement: ModuleIdentifier,
  members: IdentifierIndexSet,
  replacement_chunks: Option<Box<SsoHashSet<ChunkUkey>>>,
  non_js: IdentifierMap<HashSet<SourceType>>,
}

fn prepare_replacement(
  compilation: &Compilation,
  mut config: ConcatConfiguration,
) -> PreparedReplacement {
  let module = create_concatenated_module(compilation, &mut config);
  let graph = compilation.get_module_graph();
  let replacement = module.identifier();
  let inner_outgoing = collect_inner_outgoing_connections(graph, &config);
  let root_connections = collect_root_connections(graph, &config, replacement);

  // Source types can depend on incoming connections. Capture each member's
  // defaults once, while the original graph is still intact.
  let mut non_js = IdentifierMap::default();
  for &id in &config.modules {
    let member = graph.module_by_identifier(&id).expect("should have module");
    let sources = member.source_types(graph);
    if sources != [SourceType::JavaScript] {
      non_js.insert(
        id,
        sources
          .iter()
          .copied()
          .filter(|ty| *ty != SourceType::JavaScript)
          .collect(),
      );
    }
  }
  PreparedReplacement {
    module,
    inner_outgoing,
    root_connections,
    chunks: ChunkMembershipUpdate {
      root: config.root_module,
      replacement,
      members: config.modules,
      replacement_chunks: config.replacement_chunks,
      non_js,
    },
  }
}

fn resolve_local_aliases(prepared: &mut [PreparedReplacement]) {
  // A connection has a single global target. Inside a group that absorbed
  // a copy of a public root, both the old and the new ID name that member.
  // Derive this from membership, independent of the import traversal order.
  let partial_replacements: IdentifierMap<_> = prepared
    .iter()
    .filter(|g| g.chunks.replacement_chunks.is_some())
    .map(|g| (g.chunks.root, g.chunks.replacement))
    .collect();
  if partial_replacements.is_empty() {
    return;
  }
  for group in prepared {
    let local_module_aliases: IdentifierMap<_> = group
      .chunks
      .members
      .iter()
      .skip(1)
      .filter_map(|id| {
        partial_replacements
          .get(id)
          .map(|&replacement| (replacement, *id))
      })
      .collect();
    if !local_module_aliases.is_empty() {
      group
        .module
        .downcast_mut::<ConcatenatedModule>()
        .expect("prepared concatenated module")
        .set_local_module_aliases(local_module_aliases);
    }
  }
}

fn register_and_rewire_groups(
  compilation: &mut Compilation,
  prepared: Vec<PreparedReplacement>,
  logger: &CompilationLogger,
) {
  let start = logger.time("register modules");
  let mut copies = Vec::new();
  let mut moves = Vec::with_capacity(prepared.len());
  let mut chunks = Vec::with_capacity(prepared.len());
  for group in prepared {
    let replacement = group.chunks.replacement;
    compilation
      .get_module_graph_mut()
      .add_module_graph_module(ModuleGraphModule::new(replacement));
    ModuleGraph::clone_module_attributes(compilation, &group.chunks.root, &replacement);
    compilation
      .get_module_graph_mut()
      .add_module(group.module.finish());
    if !group.inner_outgoing.is_empty() {
      copies.push((replacement, group.inner_outgoing));
    }
    moves.push(group.root_connections);
    chunks.push(group.chunks);
  }
  logger.time_end(start);

  // All replacements are registered. Each branch now writes to only one
  // graph, in the original group order.
  let start = logger.time("update graphs");
  let chunk_graph = &mut compilation.build_chunk_graph_artifact.chunk_graph;
  let module_graph = compilation
    .build_module_graph_artifact
    .get_module_graph_mut();
  rayon::join(
    || {
      for update in chunks {
        update.apply(chunk_graph);
      }
    },
    || rewire_connections(module_graph, moves, copies),
  );
  logger.time_end(start);
}

fn rewire_connections(
  module_graph: &mut ModuleGraph,
  moves: Vec<RootConnectionUpdate>,
  copies: Vec<(ModuleIdentifier, Vec<ModuleGraphConnectionId>)>,
) {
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
  // Copies must point at the final targets, including other replaced roots.
  module_graph.copy_connections_for_groups(copies);
}

impl ChunkMembershipUpdate {
  fn apply(self, graph: &mut ChunkGraph) {
    // A public root can also be an inner module in an independent runtime.
    // Only a full replacement moves the entry and runtime records.
    let partial = self.replacement_chunks.is_some();
    let keys = if let Some(replacement_chunks) = self.replacement_chunks {
      graph.add_module(self.replacement);
      for &key in replacement_chunks.iter() {
        graph.connect_chunk_and_module(key, self.replacement);
      }
      *replacement_chunks
    } else {
      graph.get_module_chunks(self.root).clone()
    };
    for id in self.members {
      if id == self.root && !partial {
        continue;
      }
      let defaults = self.non_js.get(&id);
      for &key in &keys {
        if let Some(types) = Self::remaining_source_types(graph, &key, id, defaults) {
          graph.set_chunk_modules_source_types(&key, id, types);
        } else {
          graph.disconnect_chunk_and_module(&key, id);
        }
      }
    }

    if partial {
      return;
    }
    graph.replace_module(&self.root, &self.replacement);
    // The replacement only emits JS. Keep the original root for assets or CSS.
    if let Some(defaults) = self.non_js.get(&self.root) {
      for &key in &keys {
        if let Some(types) = Self::remaining_source_types(graph, &key, self.root, Some(defaults))
          && !types.is_empty()
        {
          graph.set_chunk_modules_source_types(&key, self.root, types);
          graph.connect_chunk_and_module(key, self.root);
        }
      }
    }
  }

  fn remaining_source_types(
    graph: &ChunkGraph,
    key: &ChunkUkey,
    id: ModuleIdentifier,
    defaults: Option<&HashSet<SourceType>>,
  ) -> Option<HashSet<SourceType>> {
    // A chunk may already restrict a module to a subset of its source types.
    match graph.get_chunk_module_source_types_override(key, id) {
      Some(types) if types.len() == 1 && types.contains(&SourceType::JavaScript) => None,
      Some(types) => {
        let mut remaining = types.clone();
        remaining.remove(&SourceType::JavaScript);
        Some(remaining)
      }
      None => defaults.cloned(),
    }
  }
}

fn create_concatenated_module(
  compilation: &Compilation,
  config: &mut ConcatConfiguration,
) -> BoxModule {
  let module_graph = compilation.get_module_graph();
  let root_module_identifier = config.root_module;

  let root_module = module_graph
    .module_by_identifier(&root_module_identifier)
    .expect("should have module");

  let root_context = RootModuleContext {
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
  ConcatenatedModule::create_and_build(
    root_context,
    &config.modules,
    Some(rspack_hash::HashFunction::Xxhash64),
    config.runtime.take(),
    compilation,
  )
}

// Keep connections from inner modules to the outside. The original inner
// modules can still be used in other chunks, so copy these connections.
fn collect_inner_outgoing_connections(
  graph: &ModuleGraph,
  group: &ConcatConfiguration,
) -> Vec<ModuleGraphConnectionId> {
  let outgoing = |&id: &ModuleIdentifier| {
    graph
      .module_graph_module_by_identifier(&id)
      .expect("inner module")
      .outgoing_connections()
      .iter()
      .filter_map(move |key| {
        let edge = graph.connection_by_id(key).expect("outgoing connection");
        let internal = group.modules.contains(edge.module_identifier())
          && is_esm_dep_like(graph.dependency_by_id(&edge.dependency_id));
        (edge.original_module_identifier == Some(id) && !internal).then_some(*key)
      })
  };
  // Small groups are already processed in parallel with their siblings.
  let inner = &group.modules[1..];
  if group.modules.len() < 128 {
    inner.iter().flat_map(outgoing).collect()
  } else {
    inner
      .par_iter()
      .with_min_len(64)
      .flat_map_iter(outgoing)
      .collect()
  }
}

// Redirect the root's external connections. A different group containing
// the original root resolves its own inner references during code generation.
fn collect_root_connections(
  graph: &ModuleGraph,
  group: &ConcatConfiguration,
  replacement: ModuleIdentifier,
) -> RootConnectionUpdate {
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
  RootConnectionUpdate {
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
