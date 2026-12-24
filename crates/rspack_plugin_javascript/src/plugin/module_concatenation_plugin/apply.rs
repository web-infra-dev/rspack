//! Build replacements against an immutable graph, then rewire them in a batch.
use std::cell::RefCell;

use rayon::prelude::*;
use rspack_collections::{IdentifierMap, SsoHashSet};
use rspack_core::{
  BoxModule, ChunkUkey, Compilation, CompilationLogger, LibIdentOptions, Logger, ModuleGraph,
  ModuleGraphConnectionId, ModuleGraphModule, ModuleIdentifier, SourceType,
  concatenated_module::{
    ConcatenatedInnerModule, ConcatenatedModule, RootModuleContext, is_esm_dep_like,
  },
  get_cached_readable_identifier,
};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use thread_local::ThreadLocal;

use super::ConcatConfiguration;

type RemainingSources = FxHashMap<(ModuleIdentifier, ChunkUkey), FxHashSet<SourceType>>;

struct PreparedGroup {
  module: BoxModule,
  inner_outgoing: Vec<ModuleGraphConnectionId>,
  root_connections: RootConnectionMove,
  config: ConcatConfiguration,
  remaining: RemainingSources,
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
  let (module, remaining) = create_concatenated_module(compilation, &mut config);
  let graph = compilation.get_module_graph();
  let inner_outgoing = inner_connections_to_copy(graph, &config);
  let root_connections = root_connections_to_move(graph, &config, module.identifier());
  PreparedGroup {
    remaining,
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
    remaining,
  } in prepared
  {
    let replacement = root_connections.replacement;
    compilation
      .get_module_graph_mut()
      .add_module_graph_module(ModuleGraphModule::new(replacement));
    ModuleGraph::clone_module_attributes(compilation, &config.root_module, &replacement);
    chunks.push((replacement, config, remaining));
    compilation
      .get_module_graph_mut()
      .add_module(module.finish());
    if !inner_outgoing.is_empty() {
      copies.push((replacement, inner_outgoing));
    }
    moves.push(root_connections);
  }
  logger.time_end(start);

  // Both graphs now have all the information they need. Each branch writes
  // to only one graph, in the original deterministic group order.
  let start = logger.time("update module and chunk graphs");
  let cg = &mut compilation.build_chunk_graph_artifact.chunk_graph;
  let module_graph = compilation
    .build_module_graph_artifact
    .get_module_graph_mut();
  rayon::join(
    || {
      for (new, config, mut remaining) in chunks {
        let root = config.root_module;
        let keys = cg.get_module_chunks(root).clone();
        cg.replace_module(&root, &new);
        for &id in &config.modules {
          for &key in &keys {
            match remaining.remove(&(id, key)) {
              Some(rest) if !rest.is_empty() => {
                cg.set_chunk_modules_source_types(&key, id, rest);
                if id == root {
                  cg.connect_chunk_and_module(key, id);
                }
              }
              None if id == root => {}
              _ => cg.disconnect_chunk_and_module(&key, id),
            }
          }
        }
      }
    },
    || {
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
    },
  );
  logger.time_end(start);
}

fn create_concatenated_module(
  compilation: &Compilation,
  config: &mut ConcatConfiguration,
) -> (BoxModule, RemainingSources) {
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
  let cg = &compilation.build_chunk_graph_artifact.chunk_graph;
  let prepare_inner = |&id: &ModuleIdentifier| {
    let module = module_graph
      .module_by_identifier(&id)
      .unwrap_or_else(|| panic!("should have module {id}"));

    // Snapshot per-chunk overrides before either graph changes. Pure JS
    // modules need neither a chunk lookup nor a thread-local buffer.
    let sources = (module.source_types(module_graph) != [SourceType::JavaScript]).then(|| {
      cg.get_module_chunks(root_module_identifier)
        .iter()
        .map(move |&chunk| {
          let mut rest = cg.get_chunk_module_source_types(&chunk, module, module_graph);
          rest.remove(&SourceType::JavaScript);
          ((id, chunk), rest)
        })
    });
    let inner = ConcatenatedInnerModule {
      id,
      size: module.size(Some(&SourceType::JavaScript)),
      shorten_id: get_cached_readable_identifier(
        &id,
        module_graph,
        &compilation.module_static_cache,
        &compilation.options.context,
      ),
    };
    (inner, sources)
  };

  let mut remaining = RemainingSources::default();
  // Groups already run in parallel. Only split large groups across workers.
  let modules = if modules_set.len() >= 128 {
    let mut buffers = ThreadLocal::<RefCell<Vec<_>>>::new();
    let modules = modules_set
      .par_iter()
      .with_min_len(64)
      .map(|id| {
        let (inner, sources) = prepare_inner(id);
        if let Some(sources) = sources {
          buffers.get_or_default().borrow_mut().extend(sources);
        }
        inner
      })
      .collect();

    remaining.reserve(buffers.iter_mut().map(|buf| buf.get_mut().len()).sum());
    for buffer in buffers {
      remaining.extend(buffer.into_inner());
    }
    modules
  } else {
    modules_set
      .iter()
      .map(|id| {
        let (inner, sources) = prepare_inner(id);
        if let Some(sources) = sources {
          remaining.extend(sources);
        }
        inner
      })
      .collect()
  };
  let module = Box::new(ConcatenatedModule::create(
    root_module_ctxt,
    modules,
    Some(rspack_hash::HashFunction::Xxhash64),
    config.runtime.take(),
    compilation,
  ))
  .build_from_modules(compilation, modules_set);
  (module, remaining)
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
