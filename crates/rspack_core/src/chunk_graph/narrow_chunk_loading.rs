use std::{collections::VecDeque, sync::OnceLock};

use rayon::prelude::*;
use rspack_collections::IdentifierMap;
use rspack_util::fx_hash::FxIndexMap;
use rustc_hash::FxHashMap;

use crate::{
  AsyncDependenciesBlockId, AsyncDependenciesBlockIdMap, ChunkGraph, ChunkUkey, Compilation,
  ConnectionState, DependenciesBlock, DependencyType, Mode, ModuleGraph, ModuleIdentifier,
  SourceType,
};

impl Compilation {
  pub fn narrow_chunk_loading(&mut self) {
    let plans = self.collect_block_loading_chunks();
    let graph = &mut self.build_chunk_graph_artifact;
    graph.chunk_graph.block_loading_chunks = plans;
  }

  fn collect_block_loading_chunks(&self) -> AsyncDependenciesBlockIdMap<Vec<ChunkUkey>> {
    let output = &self.options.output;
    // HMR and incremental rebuilds rely on group-wide loading plans. With native
    // module output, loading a chunk can also evaluate its static imports.
    if self.options.mode != Mode::Production
      || self.hot
      || self.incremental.enabled()
      || output.module
      || !matches!(output.chunk_format.as_str(), "array-push" | "commonjs")
    {
      return Default::default();
    }

    let graph = &self.build_chunk_graph_artifact;
    let cg = &graph.chunk_graph;
    let mg = self.get_module_graph();

    let mut groups = FxHashMap::<_, Vec<_>>::default();
    for (block_id, block) in mg.blocks() {
      let [dep] = block.get_dependencies() else {
        continue;
      };
      if matches!(dep.dependency_type(), DependencyType::DynamicImport)
        && let Some(group) = cg.get_block_chunk_group(block_id, &graph.chunk_group_by_ukey)
        && !group.kind.is_entrypoint()
        && group.name().is_some()
        && group.chunks.len() > 1
        && group.origins().len() > 1
        && let Some(&target) = mg.module_identifier_by_dependency_id(dep.id())
      {
        groups
          .entry(group.ukey)
          .or_default()
          .push((*block_id, target));
      }
    }

    if groups.is_empty() {
      return Default::default();
    }

    // Checking a shared chunk can involve thousands of incoming connections.
    // Inspect each distinct chunk once, independently of the group walks.
    let mut cache = FxHashMap::default();
    for key in groups.keys() {
      for &chunk in &graph.chunk_group_by_ukey.expect_get(key).chunks {
        cache.entry(chunk).or_insert(None);
      }
    }
    cache.par_iter_mut().for_each(|(&key, info)| {
      let chunk = graph.chunk_by_ukey.expect_get(&key);
      if !graph.is_runtime_chunk(chunk) {
        *info = Some(ChunkInfo::new(cg, mg, key));
      }
    });
    // Each import belongs to one group. The walks can share the costly
    // edge evaluation, but keep their visit masks and chunk order local.
    // Size the bounded shared cache by the number of participating chunks.
    let capacity = (cache.len() * 8).clamp(64, 65_536).next_power_of_two();
    let edges: Vec<_> = std::iter::repeat_with(EdgeSlot::new)
      .take(capacity)
      .collect();
    groups
      .into_par_iter()
      .flat_map_iter(|(key, imports)| {
        let mut plans = Vec::new();
        let group = graph.chunk_group_by_ukey.expect_get(&key);
        let mut chunks = FxIndexMap::default();
        let mut roots = Vec::new();
        for &key in &group.chunks {
          let chunk = graph.chunk_by_ukey.expect_get(&key);
          let Some(info) = &cache[&key] else {
            continue;
          };
          if cg.get_number_of_entry_modules(&key) != 0 || cg.has_chunk_runtime_modules(&key) {
            return plans;
          }
          let keep = info.keep || chunk.name() == group.name();
          chunks.insert(key, if keep { u64::MAX } else { 0 });
          roots.extend_from_slice(&info.shared_roots);
        }
        if chunks.len() > 1 && chunks.values().any(|mask| *mask == 0) {
          let batches = imports.chunks(u64::BITS as usize);
          // A large split chunk can exceed the shared cache. Keep misses
          // across batches of this group without allocating for a single batch.
          let mut overflow = (batches.len() > 1).then(IdentifierMap::default);
          for batch in batches {
            collect(
              self,
              batch,
              &roots,
              chunks.clone(),
              &edges,
              &mut overflow,
              &mut plans,
            );
          }
        }
        plans
      })
      .collect()
  }
}

struct ChunkInfo {
  keep: bool,
  shared_roots: Vec<ModuleIdentifier>,
}

impl ChunkInfo {
  fn new(cg: &ChunkGraph, mg: &ModuleGraph, key: ChunkUkey) -> Self {
    let chunk = cg.expect_chunk_graph_chunk(&key);
    let mut keep = chunk.modules().is_empty();
    let mut shared_roots = Vec::new();
    // CSS (including extracted CSS), federation and other non-JS handlers
    // can have effects as soon as the chunk is requested.
    let has_effects = |ty: &SourceType| {
      !matches!(
        ty,
        SourceType::JavaScript | SourceType::Asset | SourceType::AssetUrl
      )
    };
    let overrides = chunk.source_types_by_module.as_ref();
    for module in chunk.modules() {
      let observable = match overrides.and_then(|types| types.get(module)) {
        Some(types) => types.iter().any(has_effects),
        None => mg
          .module_by_identifier(module)
          .is_none_or(|m| m.source_types(mg).iter().any(has_effects)),
      };
      if observable
        || mg.get_incoming_connections(module).any(|c| {
          mg.dependency_by_id(&c.dependency_id)
            .as_module_dependency()
            .is_some_and(|dep| dep.weak())
        })
      {
        keep = true;
        if mg.get_outgoing_connections(module).next().is_some() {
          shared_roots.push(*module);
        }
      }
    }
    Self { keep, shared_roots }
  }
}

type SyncEdges = Option<Vec<(ModuleIdentifier, ConnectionState)>>;
type EdgeSlot = OnceLock<(ModuleIdentifier, SyncEdges)>;

// A bit represents one import site. Merge incoming bits before visiting a
// shared dependency so that long shared paths are traversed together.
fn collect(
  compilation: &Compilation,
  imports: &[(AsyncDependenciesBlockId, ModuleIdentifier)],
  shared_roots: &[ModuleIdentifier],
  mut chunks: FxIndexMap<ChunkUkey, u64>,
  edges: &[EdgeSlot],
  overflow: &mut Option<IdentifierMap<SyncEdges>>,
  plans: &mut Vec<(AsyncDependenciesBlockId, Vec<ChunkUkey>)>,
) {
  let cg = &compilation.build_chunk_graph_artifact.chunk_graph;
  let mut walk = Walk::default();
  let mut fallback = 0;
  // A weak import can execute any registered target. A chunk handler can
  // also start another load (e.g. a shared module's fallback). Include
  // these roots in every site's walk, including the nested import check.
  for &module in shared_roots {
    walk.add(module, u64::MAX);
  }
  for (i, &(_, module)) in imports.iter().enumerate() {
    let mask = 1u64 << i;
    if cg
      .try_get_module_chunks(&module)
      .is_some_and(|owners| owners.iter().any(|k| chunks.contains_key(k)))
    {
      walk.add(module, mask);
    } else {
      fallback |= mask;
    }
  }

  while let Some(module) = walk.queue.pop_front() {
    let mask = std::mem::take(&mut walk.visits.entry(module).or_default().pending) & !fallback;
    if mask == 0 {
      continue;
    }
    let Some(owners) = cg.try_get_module_chunks(&module) else {
      fallback |= mask;
      continue;
    };
    for key in owners {
      if let Some(load) = chunks.get_mut(key) {
        *load |= mask;
      }
    }
    // Share expensive edge evaluation across groups without locking a
    // whole shard. On collision, check the full id and bound the search.
    let hash = module.precomputed_hash() as usize;
    let cached = (0..4).find_map(|offset| {
      let slot = &edges[hash.wrapping_add(offset) & (edges.len() - 1)];
      let (key, value) = slot.get_or_init(|| (module, sync_edges(compilation, module)));
      (*key == module).then_some(value)
    });
    let uncached;
    let result = if let Some(value) = cached {
      value
    } else if let Some(overflow) = overflow {
      overflow
        .entry(module)
        .or_insert_with(|| sync_edges(compilation, module))
    } else {
      uncached = sync_edges(compilation, module);
      &uncached
    };
    let Some(children) = result else {
      fallback |= mask;
      continue;
    };
    for &(child, state) in children.iter() {
      // Ancestors already supply non-local dependencies. Transitive-only
      // edges still forward dependencies even if another group owns them.
      if state.is_true()
        && cg.try_get_module_chunks(&child).is_some_and(|owners| {
          !owners.is_empty() && !owners.iter().any(|key| chunks.contains_key(key))
        })
      {
        continue;
      }
      walk.add(child, mask);
    }
  }

  for (i, &(block, _)) in imports.iter().enumerate() {
    let bit = 1u64 << i;
    if fallback & bit == 0 && chunks.values().any(|mask| mask & bit == 0) {
      plans.push((
        block,
        chunks
          .iter()
          .filter_map(|(k, m)| (m & bit != 0).then_some(*k))
          .collect(),
      ));
    }
  }
}

fn sync_edges(compilation: &Compilation, module: ModuleIdentifier) -> SyncEdges {
  let mg = compilation.get_module_graph();
  let mut edges = Vec::new();
  let graph = &compilation.build_module_graph_artifact;
  for connection in mg.get_outgoing_connections(&module) {
    let state = connection.active_state(
      mg,
      None,
      &compilation.module_graph_cache_artifact,
      &graph.side_effects_state_artifact,
      &compilation.exports_info_artifact,
    );
    if state.is_false() {
      continue;
    }
    let dep = &connection.dependency_id;
    // A nested import may rely on everything in this group being available.
    if mg.get_parent_block(dep).is_some() || mg.is_lazy_dependency(dep) {
      return None;
    }
    edges.push((*connection.module_identifier(), state));
  }
  Some(edges)
}

#[derive(Default)]
struct Visit {
  seen: u64,
  pending: u64,
}

#[derive(Default)]
struct Walk {
  queue: VecDeque<ModuleIdentifier>,
  visits: IdentifierMap<Visit>,
}

impl Walk {
  fn add(&mut self, module: ModuleIdentifier, mask: u64) {
    let visit = self.visits.entry(module).or_default();
    let new = mask & !visit.seen;
    if new != 0 {
      if visit.pending == 0 {
        self.queue.push_back(module);
      }
      visit.pending |= new;
      visit.seen |= new;
    }
  }
}
