use std::collections::VecDeque;

use rspack_collections::IdentifierMap;
use rspack_core::{
  AsyncDependenciesBlockIdentifier, AsyncDependenciesBlockIdentifierMap, ChunkGraph, ChunkGroup,
  ChunkUkey, Compilation, CompilationAfterOptimizeChunkModules, ConnectionState, DependenciesBlock,
  DependencyType, Mode, ModuleGraph, ModuleIdentifier, Plugin, SourceType,
};
use rspack_error::Result;
use rspack_hook::{plugin, plugin_hook};
use rspack_util::fx_hash::FxIndexMap;
use rustc_hash::FxHashMap;

#[plugin]
#[derive(Debug, Default)]
pub(super) struct NarrowChunkLoadingPlugin;

impl Plugin for NarrowChunkLoadingPlugin {
  fn name(&self) -> &'static str {
    "NarrowChunkLoadingPlugin"
  }

  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx
      .compilation_hooks
      .after_optimize_chunk_modules
      .tap(after_optimize_chunk_modules::new(self));
    Ok(())
  }
}

#[plugin_hook(CompilationAfterOptimizeChunkModules for NarrowChunkLoadingPlugin)]
async fn after_optimize_chunk_modules(&self, compilation: &mut Compilation) -> Result<()> {
  let plans = collect_block_loading_chunks(compilation);
  compilation
    .build_chunk_graph_artifact
    .chunk_graph
    .set_block_loading_chunks(plans);
  Ok(())
}

fn collect_block_loading_chunks(
  compilation: &Compilation,
) -> AsyncDependenciesBlockIdentifierMap<Vec<ChunkUkey>> {
  let mut plans = AsyncDependenciesBlockIdentifierMap::default();
  let output = &compilation.options.output;
  // HMR and incremental rebuilds rely on group-wide loading plans. With native
  // module output, loading a chunk can also evaluate its static imports.
  if compilation.options.mode != Mode::Production
    || compilation.hot
    || compilation.incremental.enabled()
    || output.module
    || !matches!(output.chunk_format.as_str(), "array-push" | "commonjs")
  {
    return plans;
  }

  let graph = &compilation.build_chunk_graph_artifact;
  let mg = compilation.get_module_graph();

  let mut groups = FxHashMap::<_, Vec<_>>::default();
  for (block_id, group_id) in graph.chunk_graph.block_chunk_groups() {
    let Some(group) = graph.chunk_group_by_ukey.get(group_id) else {
      continue;
    };
    if group.kind.is_entrypoint()
      || group.name().is_none()
      || group.chunks.len() < 2
      || group.origins().len() < 2
    {
      continue;
    }
    let Some(block) = mg.block_by_id(block_id) else {
      continue;
    };
    let [dep] = block.get_dependencies() else {
      continue;
    };
    if !matches!(dep.dependency_type(), DependencyType::DynamicImport) {
      continue;
    }
    let Some(&target) = mg.module_identifier_by_dependency_id(dep.id()) else {
      continue;
    };

    groups
      .entry(*group_id)
      .or_default()
      .push((*block_id, target));
  }

  let mut chunks = FxHashMap::default();
  let mut edges = IdentifierMap::default();
  for (key, imports) in groups {
    let group = graph.chunk_group_by_ukey.expect_get(&key);
    if let Some(group) = LoadingGroup::new(compilation, group, &mut chunks) {
      for batch in imports.chunks(u64::BITS as usize) {
        group.collect(compilation, batch, &mut edges, &mut plans);
      }
    }
  }
  plans
}

struct ChunkInfo {
  keep: bool,
  shared_roots: Vec<ModuleIdentifier>,
}

impl ChunkInfo {
  fn new(cg: &ChunkGraph, mg: &ModuleGraph, key: ChunkUkey) -> Self {
    let chunk = cg.expect_chunk_graph_chunk(&key);
    let mut info = Self {
      keep: chunk.modules().is_empty(),
      shared_roots: Vec::new(),
    };
    for module in chunk.modules() {
      // CSS (including extracted CSS), federation and other non-JS handlers
      // can have effects as soon as the chunk is requested.
      let has_effects = |ty: &SourceType| {
        !matches!(
          ty,
          SourceType::JavaScript | SourceType::Asset | SourceType::AssetUrl
        )
      };
      let observable = match chunk.module_source_types_override(module) {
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
        info.keep = true;
        if mg.get_outgoing_connections(module).next().is_some() {
          info.shared_roots.push(*module);
        }
      }
    }
    info
  }
}

type SyncEdges = IdentifierMap<Option<Vec<(ModuleIdentifier, ConnectionState)>>>;

struct LoadingGroup {
  chunks: FxIndexMap<ChunkUkey, u64>,
  shared_roots: Vec<ModuleIdentifier>,
}

impl LoadingGroup {
  fn new(
    compilation: &Compilation,
    group: &ChunkGroup,
    cache: &mut FxHashMap<ChunkUkey, Option<ChunkInfo>>,
  ) -> Option<Self> {
    let graph = &compilation.build_chunk_graph_artifact;
    let cg = &graph.chunk_graph;
    let mg = compilation.get_module_graph();
    let mut chunks = FxIndexMap::default();
    let mut shared_roots = Vec::new();
    // Before ID assignment, checking for a runtime walks the chunk's groups.
    // Cache that result too, so a shared chunk only pays for the walk once.
    for &key in &group.chunks {
      let chunk = graph.chunk_by_ukey.expect_get(&key);
      let Some(info) = cache
        .entry(key)
        .or_insert_with(|| (!graph.is_runtime_chunk(chunk)).then(|| ChunkInfo::new(cg, mg, key)))
      else {
        continue;
      };
      if cg.get_number_of_entry_modules(&key) != 0 || cg.has_chunk_runtime_modules(&key) {
        return None;
      }
      let keep = info.keep || chunk.name() == group.name();
      chunks.insert(key, if keep { u64::MAX } else { 0 });
      shared_roots.extend_from_slice(&info.shared_roots);
    }
    (chunks.len() > 1 && chunks.values().any(|mask| *mask == 0)).then_some(Self {
      chunks,
      shared_roots,
    })
  }

  // A bit represents one import site. Merge incoming bits before visiting a
  // shared dependency so that long shared paths are traversed together.
  fn collect(
    &self,
    compilation: &Compilation,
    imports: &[(AsyncDependenciesBlockIdentifier, ModuleIdentifier)],
    edges: &mut SyncEdges,
    plans: &mut AsyncDependenciesBlockIdentifierMap<Vec<ChunkUkey>>,
  ) {
    let cg = &compilation.build_chunk_graph_artifact.chunk_graph;
    let mut chunks = self.chunks.clone();
    let mut visits = IdentifierMap::<Visit>::default();
    let mut queue = VecDeque::new();
    let mut fallback = 0;
    // A weak import can execute any registered target. A chunk handler can
    // also start another load (e.g. a shared module's fallback). Include
    // these roots in every site's walk, including the nested import check.
    for (module, mask) in self.shared_roots.iter().map(|m| (*m, u64::MAX)).chain(
      imports
        .iter()
        .enumerate()
        .map(|(i, (_, m))| (*m, 1u64 << i)),
    ) {
      if cg
        .try_get_module_chunks(&module)
        .is_some_and(|owners| owners.iter().any(|k| chunks.contains_key(k)))
      {
        visits
          .entry(module)
          .or_default()
          .add(&mut queue, module, mask);
      } else {
        fallback |= mask;
      }
    }

    while let Some(module) = queue.pop_front() {
      let mask = std::mem::take(&mut visits.entry(module).or_default().pending) & !fallback;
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
      let Some(children) = edges
        .entry(module)
        .or_insert_with(|| Self::edges(compilation, module))
      else {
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
        visits
          .entry(child)
          .or_default()
          .add(&mut queue, child, mask);
      }
    }

    for (i, &(block, _)) in imports.iter().enumerate() {
      let bit = 1u64 << i;
      if fallback & bit == 0 && chunks.values().any(|mask| mask & bit == 0) {
        plans.insert(
          block,
          chunks
            .iter()
            .filter_map(|(k, m)| (m & bit != 0).then_some(*k))
            .collect(),
        );
      }
    }
  }

  fn edges(
    compilation: &Compilation,
    module: ModuleIdentifier,
  ) -> Option<Vec<(ModuleIdentifier, ConnectionState)>> {
    let mg = compilation.get_module_graph();
    let mut edges = Vec::new();
    for connection in mg.get_outgoing_connections(&module) {
      let state = connection.active_state(
        mg,
        None,
        &compilation.module_graph_cache_artifact,
        &compilation
          .build_module_graph_artifact
          .side_effects_state_artifact,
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
}

#[derive(Default)]
struct Visit {
  seen: u64,
  pending: u64,
}

impl Visit {
  fn add(&mut self, queue: &mut VecDeque<ModuleIdentifier>, module: ModuleIdentifier, mask: u64) {
    let new = mask & !self.seen;
    if new != 0 {
      if self.pending == 0 {
        queue.push_back(module);
      }
      self.pending |= new;
      self.seen |= new;
    }
  }
}
