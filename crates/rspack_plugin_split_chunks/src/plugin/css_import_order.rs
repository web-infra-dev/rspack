use std::{
  cmp::Reverse,
  collections::{BinaryHeap, VecDeque},
};

use rspack_collections::{IdentifierMap, IdentifierSet};
use rspack_core::{
  ChunkGroupUkey, ChunkUkey, Compilation, DependencyType, Module, ModuleGraph, ModuleIdentifier,
  SourceType, incremental::Mutation, module_chunk_condition,
};
use rspack_error::Result;
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;

use crate::{
  CacheGroup, SplitChunkSizes,
  common::{ModuleChunkMap, ModuleSizes},
};

/// Whether a `SourceType` emits native builtin CSS.
pub(crate) fn is_css_source_type(ty: SourceType) -> bool {
  matches!(ty, SourceType::Css | SourceType::CssImport)
}

fn is_emitted_css_module(module: &dyn Module, module_graph: &ModuleGraph) -> bool {
  module
    .source_types(module_graph)
    .iter()
    .any(|ty| is_css_source_type(*ty))
}

/// Ordered cascade sequence of CSS modules originating from a single stylesheet's
/// `@import` tree.
#[derive(Debug)]
pub(crate) struct CssImportChain {
  pub modules: Vec<ModuleIdentifier>,
}

/// Precomputed single-stylesheet `@import` chains for native builtin CSS (`DependencyType::CssImport`).
#[derive(Debug, Default)]
pub(crate) struct CssImportOrderContext {
  pub chains: Vec<CssImportChain>,
  /// Maps each module participating in at least one chain to `(chain_index, pos_in_chain)`.
  pub module_positions: IdentifierMap<SmallVec<[(usize, usize); 2]>>,
}

impl CssImportOrderContext {
  pub fn is_empty(&self) -> bool {
    self.chains.is_empty()
  }

  pub fn contains_module(&self, module: &ModuleIdentifier) -> bool {
    self.module_positions.contains_key(module)
  }

  pub fn collect(all_modules: &[ModuleIdentifier], compilation: &Compilation) -> Self {
    let module_graph = compilation.get_module_graph();
    let chunk_graph = &compilation.build_chunk_graph_artifact.chunk_graph;

    let mut css_import_children: IdentifierMap<Vec<ModuleIdentifier>> = IdentifierMap::default();
    let mut has_incoming_css_import: IdentifierSet = IdentifierSet::default();
    let mut has_non_css_import_incoming: IdentifierSet = IdentifierSet::default();

    for &module_id in all_modules {
      let Some(module) = module_graph.module_by_identifier(&module_id) else {
        continue;
      };
      let module_in_chunk = !chunk_graph.get_module_chunks(module_id).is_empty();
      let module_is_css = module_in_chunk && is_emitted_css_module(module.as_ref(), module_graph);

      let mut css_imports: Vec<((i32, u32, usize), ModuleIdentifier)> = Vec::new();

      for (idx, conn) in module_graph
        .get_ordered_outgoing_connections(&module_id)
        .enumerate()
      {
        let dep = module_graph.dependency_by_id(&conn.dependency_id);
        let target = *conn.module_identifier();
        if chunk_graph.get_module_chunks(target).is_empty() {
          continue;
        }

        match dep.dependency_type() {
          DependencyType::CssImport => {
            if !module_is_css {
              continue;
            }
            let Some(target_mod) = module_graph.module_by_identifier(&target) else {
              continue;
            };
            if !is_emitted_css_module(target_mod.as_ref(), module_graph) {
              continue;
            }
            let sort_key = (
              dep.source_order().unwrap_or(i32::MAX),
              dep.range().map_or(u32::MAX, |r| r.start),
              idx,
            );
            css_imports.push((sort_key, target));
            has_incoming_css_import.insert(target);
          }
          _ => {
            has_non_css_import_incoming.insert(target);
          }
        }
      }

      if !css_imports.is_empty() {
        css_imports.sort_by_key(|(key, _)| *key);
        css_import_children.insert(
          module_id,
          css_imports.into_iter().map(|(_, target)| target).collect(),
        );
      }
    }

    let mut ctx = Self::default();

    // Build native CSS chains by DFS post-order from CSS roots.
    if !css_import_children.is_empty() {
      let mut roots: Vec<ModuleIdentifier> = all_modules
        .iter()
        .copied()
        .filter(|module_id| {
          css_import_children.contains_key(module_id)
            && (!has_incoming_css_import.contains(module_id)
              || has_non_css_import_incoming.contains(module_id)
              || chunk_graph.is_entry_module(module_id))
        })
        .collect();

      let mut covered = IdentifierSet::default();
      for &root in &roots {
        let mut visited = IdentifierSet::default();
        let mut chain = Vec::new();
        collect_css_import_post_order(root, &css_import_children, &mut visited, &mut chain);
        covered.extend(visited);
        if chain.len() >= 2 {
          ctx.push_chain(chain);
        }
      }

      // Deterministic fallback for disconnected pure-CSS cycles with no external root.
      if covered.len() < css_import_children.len() {
        roots.clear();
        roots.extend(
          all_modules
            .iter()
            .copied()
            .filter(|m| css_import_children.contains_key(m) && !covered.contains(m)),
        );
        for root in roots {
          if covered.contains(&root) {
            continue;
          }
          let mut visited = IdentifierSet::default();
          let mut chain = Vec::new();
          collect_css_import_post_order(root, &css_import_children, &mut visited, &mut chain);
          covered.extend(visited);
          if chain.len() >= 2 {
            ctx.push_chain(chain);
          }
        }
      }
    }

    ctx
  }

  fn push_chain(&mut self, modules: Vec<ModuleIdentifier>) {
    let chain_idx = self.chains.len();
    for (pos, &module) in modules.iter().enumerate() {
      self
        .module_positions
        .entry(module)
        .or_default()
        .push((chain_idx, pos));
    }
    self.chains.push(CssImportChain { modules });
  }

  /// Order a subset of chain modules in topological `@import` order, breaking ties by
  /// original index in `modules`.
  pub fn topological_order_subset(&self, modules: &[ModuleIdentifier]) -> Vec<usize> {
    let n = modules.len();
    if n <= 1 {
      return (0..n).collect();
    }

    let mut pos_by_module: IdentifierMap<usize> =
      IdentifierMap::with_capacity_and_hasher(n, Default::default());
    let mut touched_chains: FxHashSet<usize> = FxHashSet::default();
    for (idx, &module) in modules.iter().enumerate() {
      pos_by_module.insert(module, idx);
      if let Some(positions) = self.module_positions.get(&module) {
        for &(chain_idx, _) in positions {
          touched_chains.insert(chain_idx);
        }
      }
    }

    let mut edges: FxHashSet<(usize, usize)> = FxHashSet::default();
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut in_degree: Vec<usize> = vec![0; n];

    let mut sorted_chains: Vec<usize> = touched_chains.into_iter().collect();
    sorted_chains.sort_unstable();
    for chain_idx in sorted_chains {
      let mut prev_idx: Option<usize> = None;
      for &module in &self.chains[chain_idx].modules {
        if let Some(&idx) = pos_by_module.get(&module) {
          if let Some(prev) = prev_idx
            && prev != idx
            && edges.insert((prev, idx))
          {
            adj[prev].push(idx);
            in_degree[idx] += 1;
          }
          prev_idx = Some(idx);
        }
      }
    }

    stable_kahn_sort(n, &adj, &mut in_degree)
  }
}

fn collect_css_import_post_order(
  module: ModuleIdentifier,
  children_map: &IdentifierMap<Vec<ModuleIdentifier>>,
  visited: &mut IdentifierSet,
  out: &mut Vec<ModuleIdentifier>,
) {
  if !visited.insert(module) {
    return;
  }
  if let Some(children) = children_map.get(&module) {
    for &child in children {
      collect_css_import_post_order(child, children_map, visited, out);
    }
  }
  out.push(module);
}

/// Stable Kahn topological sort preserving original index order on ties, with a
/// deterministic cycle fallback.
fn stable_kahn_sort(n: usize, adj: &[Vec<usize>], in_degree: &mut [usize]) -> Vec<usize> {
  let mut heap: BinaryHeap<Reverse<usize>> = BinaryHeap::with_capacity(n);
  for (i, &deg) in in_degree.iter().enumerate() {
    if deg == 0 {
      heap.push(Reverse(i));
    }
  }

  let mut visited = vec![false; n];
  let mut order = Vec::with_capacity(n);

  while order.len() < n {
    if let Some(Reverse(u)) = heap.pop() {
      if visited[u] {
        continue;
      }
      visited[u] = true;
      order.push(u);
      for &v in &adj[u] {
        if !visited[v] {
          in_degree[v] = in_degree[v].saturating_sub(1);
          if in_degree[v] == 0 {
            heap.push(Reverse(v));
          }
        }
      }
    } else {
      // Deterministic cycle break: pick unvisited node with smallest (in_degree, original_index).
      let next = (0..n)
        .filter(|&i| !visited[i])
        .min_by_key(|&i| (in_degree[i], i))
        .expect("unvisited node must exist while order.len() < n");
      visited[next] = true;
      order.push(next);
      for &v in &adj[next] {
        if !visited[v] {
          in_degree[v] = in_degree[v].saturating_sub(1);
          if in_degree[v] == 0 {
            heap.push(Reverse(v));
          }
        }
      }
    }
  }

  order
}

fn sandwich_min_size(cache_group: &CacheGroup, css_ty: SourceType) -> f64 {
  if let Some(&explicit_css) = cache_group.min_size.get(&css_ty)
    && explicit_css > 0.0
  {
    return explicit_css;
  }
  if let Some(&js_min) = cache_group.min_size.get(&SourceType::JavaScript)
    && js_min > 0.0
  {
    return js_min;
  }
  0.0
}

fn allowed_max_requests_for_chunk(
  chunk_ukey: &ChunkUkey,
  cache_group: &CacheGroup,
  compilation: &Compilation,
) -> (f64, u32) {
  let chunk_db = &compilation.build_chunk_graph_artifact.chunk_by_ukey;
  let chunk_group_db = &compilation.build_chunk_graph_artifact.chunk_group_by_ukey;
  let chunk = chunk_db.expect_get(chunk_ukey);
  let allowed = if chunk.is_only_initial(chunk_group_db) {
    cache_group.max_initial_requests
  } else if chunk.can_be_initial(chunk_group_db) {
    f64::max(
      cache_group.max_initial_requests,
      cache_group.max_async_requests,
    )
  } else {
    cache_group.max_async_requests
  };
  let actual = chunk
    .groups()
    .iter()
    .map(|g| chunk_group_db.expect_get(g).chunks.len())
    .reduce(usize::max)
    .map_or(0, |requests| requests as u32);
  (allowed, actual)
}

/// Cost-gating for sandwiched CSS `@import` extraction (Strategy 1 vs Strategy 2).
///
/// Extracting a middle CSS module out of `source_chunk` (leaving an earlier `@import`
/// of the same stylesheet behind in `source_chunk`) forces a bisection `pre_chunk`
/// to preserve cascade order. When the split is not enforced, check both the extra
/// request budget and the sandwich `minSize` threshold; if unmet, keep the sandwiched
/// CSS module(s) inlined in `source_chunk` instead of paying for bisection.
#[allow(clippy::too_many_arguments)]
pub(crate) fn filter_sandwiched_css_chunks(
  css_import_order: &CssImportOrderContext,
  placed_module_chunks: &mut ModuleChunkMap,
  used_chunks: &FxHashSet<ChunkUkey>,
  new_chunk: ChunkUkey,
  is_reuse_existing_chunk: bool,
  enforce_size_exceeded: bool,
  cache_group: &CacheGroup,
  module_sizes: &ModuleSizes,
  compilation: &Compilation,
) {
  if css_import_order.is_empty() || enforce_size_exceeded {
    return;
  }

  // Fast check: skip if no module in `placed_module_chunks` belongs to any CSS import chain.
  let chain_modules_in_group: Vec<ModuleIdentifier> = match &*placed_module_chunks {
    ModuleChunkMap::Shared { modules, .. } => modules
      .iter()
      .copied()
      .filter(|m| css_import_order.contains_module(m))
      .collect(),
    ModuleChunkMap::ByModule(placements) => placements
      .keys()
      .copied()
      .filter(|m| css_import_order.contains_module(m))
      .collect(),
  };
  if chain_modules_in_group.is_empty() {
    return;
  }

  let chunk_graph = &compilation.build_chunk_graph_artifact.chunk_graph;
  let mut rejected_pairs: Vec<(ModuleIdentifier, ChunkUkey)> = Vec::new();

  for &source_chunk in used_chunks {
    if source_chunk == new_chunk {
      continue;
    }

    let mut extracting_in_source: IdentifierSet = chain_modules_in_group
      .iter()
      .copied()
      .filter(|m| {
        placed_module_chunks
          .get(m)
          .is_some_and(|chunks| chunks.contains(&source_chunk))
      })
      .collect();
    if extracting_in_source.is_empty() {
      continue;
    }

    // Iterate to a fixpoint: rejecting a sandwiched module leaves it in `source_chunk`,
    // which can in turn make a later extracted module in the same chain sandwiched.
    loop {
      let mut sandwiched: Vec<ModuleIdentifier> = Vec::new();
      for &module in &extracting_in_source {
        let Some(positions) = css_import_order.module_positions.get(&module) else {
          continue;
        };
        let is_sandwiched = positions.iter().any(|&(chain_idx, pos)| {
          css_import_order.chains[chain_idx].modules[..pos]
            .iter()
            .any(|earlier| {
              !extracting_in_source.contains(earlier)
                && chunk_graph.is_module_in_chunk(earlier, source_chunk)
            })
        });
        if is_sandwiched {
          sandwiched.push(module);
        }
      }

      if sandwiched.is_empty() {
        break;
      }

      // Check extra request budget for the bisected pre-chunk (+1 beyond normal split).
      let (allowed_max_request, actual_requests) =
        allowed_max_requests_for_chunk(&source_chunk, cache_group, compilation);
      let exceeds_requests = (actual_requests as f64 + 1.0) >= allowed_max_request;

      // Check sandwich real CSS size cost against effective minSize threshold.
      let mut sandwiched_css_sizes: SplitChunkSizes = SplitChunkSizes::empty();
      for &module in &sandwiched {
        if let Some(sizes) = module_sizes.get(&module) {
          for (ty, size) in sizes.iter() {
            if is_css_source_type(*ty) {
              *sandwiched_css_sizes.entry(*ty).or_default() += *size;
            }
          }
        }
      }
      let below_min_size = sandwiched_css_sizes.iter().any(|(ty, size)| {
        let threshold = sandwich_min_size(cache_group, *ty);
        threshold > 0.0 && *size < threshold
      });

      if exceeds_requests || below_min_size {
        for module in sandwiched {
          extracting_in_source.remove(&module);
          rejected_pairs.push((module, source_chunk));
        }
      } else {
        break;
      }
    }
  }

  if rejected_pairs.is_empty() {
    return;
  }

  let mut affected_modules = IdentifierSet::default();
  for (module, source_chunk) in rejected_pairs {
    placed_module_chunks.remove_chunk(&module, &source_chunk);
    affected_modules.insert(module);
  }

  // If reusing an existing destination chunk and all source placements for an affected
  // module were rejected, drop the destination self-placement too so no-op splits skip cleanly.
  if is_reuse_existing_chunk {
    for module in affected_modules {
      let only_reused_dest = placed_module_chunks
        .get(&module)
        .is_some_and(|chunks| chunks.len() == 1 && chunks.contains(&new_chunk));
      if only_reused_dest {
        placed_module_chunks.remove_chunk(&module, &new_chunk);
      }
    }
  }
}

/// Post-pass after all `cacheGroups` and `maxSize` splits:
/// 1. Bisect any chunk that contains non-contiguous runs of a `CssImportChain`
///    separated by modules of that chain in other chunks of a shared `ChunkGroup`.
/// 2. Topologically reorder `ChunkGroup.chunks` so every `@import` chain flows
///    left-to-right across chunks.
/// 3. Mark async `ChunkGroup`s whose CSS `@import` chain spans `>= 2` chunks so
///    codegen emits right-to-left anchored `<link>` insertion (`insertBefore`).
pub(crate) async fn normalize_css_import_chunks(
  compilation: &mut Compilation,
  css_import_order: &CssImportOrderContext,
) -> Result<()> {
  if css_import_order.is_empty() {
    return Ok(());
  }

  bisect_sandwiched_chunks(compilation, css_import_order).await?;
  reorder_chunk_groups_and_mark_async(compilation, css_import_order);

  Ok(())
}

async fn bisect_sandwiched_chunks(
  compilation: &mut Compilation,
  css_import_order: &CssImportOrderContext,
) -> Result<()> {
  const MAX_BISECT_PASSES: usize = 64;

  for _pass in 0..MAX_BISECT_PASSES {
    let mut split_plans: Vec<(ChunkUkey, Vec<Vec<ModuleIdentifier>>)> = Vec::new();

    // Deterministic chunk ordering by (min group index, index in group, ukey).
    let mut chunk_ukeys: Vec<ChunkUkey> = compilation
      .build_chunk_graph_artifact
      .chunk_by_ukey
      .keys()
      .copied()
      .collect();
    chunk_ukeys.sort_by_cached_key(|ukey| {
      let chunk = compilation
        .build_chunk_graph_artifact
        .chunk_by_ukey
        .expect_get(ukey);
      let group_pos = chunk
        .groups()
        .iter()
        .map(|g| {
          let group = compilation
            .build_chunk_graph_artifact
            .chunk_group_by_ukey
            .expect_get(g);
          let pos = group
            .chunks
            .iter()
            .position(|c| c == ukey)
            .unwrap_or(usize::MAX);
          (group.index.unwrap_or(u32::MAX), pos)
        })
        .min()
        .unwrap_or((u32::MAX, usize::MAX));
      (group_pos, *ukey)
    });

    {
      let chunk_graph = &compilation.build_chunk_graph_artifact.chunk_graph;
      let chunk_by_ukey = &compilation.build_chunk_graph_artifact.chunk_by_ukey;
      let chunk_group_by_ukey = &compilation.build_chunk_graph_artifact.chunk_group_by_ukey;

      for &chunk_ukey in &chunk_ukeys {
        let Some(chunk) = chunk_by_ukey.get(&chunk_ukey) else {
          continue;
        };
        if chunk.groups().is_empty() {
          continue;
        }

        // Sibling chunks sharing at least one ChunkGroup with `chunk_ukey`.
        let mut sibling_chunks: FxHashSet<ChunkUkey> = FxHashSet::default();
        for group_ukey in chunk.groups() {
          let group = chunk_group_by_ukey.expect_get(group_ukey);
          for &c in &group.chunks {
            if c != chunk_ukey {
              sibling_chunks.insert(c);
            }
          }
        }
        if sibling_chunks.is_empty() {
          continue;
        }

        // Collect all chains touched by modules currently in `chunk_ukey`.
        let mut touched_chains: FxHashSet<usize> = FxHashSet::default();
        for module_id in chunk_graph.get_chunk_modules_identifier(&chunk_ukey) {
          if let Some(positions) = css_import_order.module_positions.get(module_id) {
            for &(chain_idx, _) in positions {
              touched_chains.insert(chain_idx);
            }
          }
        }
        if touched_chains.is_empty() {
          continue;
        }

        let mut sorted_chains: Vec<usize> = touched_chains.into_iter().collect();
        sorted_chains.sort_unstable();

        // Find the first chain with a genuine sandwich gap in `chunk_ukey` and
        // split all earlier runs out of `chunk_ukey` (keeping the last run + all
        // JS/non-chain modules in `chunk_ukey`).
        for chain_idx in sorted_chains {
          let chain = &css_import_order.chains[chain_idx];
          let mut runs: Vec<Vec<ModuleIdentifier>> = Vec::new();
          let mut current_run: Vec<ModuleIdentifier> = Vec::new();
          let mut saw_external_between = false;

          for &module_id in &chain.modules {
            if chunk_graph.is_module_in_chunk(&module_id, chunk_ukey) {
              if saw_external_between && !current_run.is_empty() {
                runs.push(std::mem::take(&mut current_run));
                saw_external_between = false;
              }
              current_run.push(module_id);
            } else if !current_run.is_empty() {
              let in_sibling = chunk_graph
                .get_module_chunks(module_id)
                .iter()
                .any(|c| sibling_chunks.contains(c));
              if in_sibling {
                saw_external_between = true;
              }
            }
          }
          if !current_run.is_empty() {
            runs.push(current_run);
          }

          if runs.len() >= 2 {
            // Keep the last run in `chunk_ukey`; move each earlier run into a new pre-chunk.
            runs.pop();
            split_plans.push((chunk_ukey, runs));
            break;
          }
        }
      }
    }

    if split_plans.is_empty() {
      break;
    }

    let mut made_progress = false;
    for (orig_chunk_ukey, pre_runs) in split_plans {
      for run_modules in pre_runs {
        let new_chunk_ukey =
          Compilation::add_chunk(&mut compilation.build_chunk_graph_artifact.chunk_by_ukey);
        if let Some(mut mutations) = compilation.incremental.mutations_write() {
          mutations.add(Mutation::ChunkAdd {
            chunk: new_chunk_ukey,
          });
        }
        compilation
          .build_chunk_graph_artifact
          .chunk_graph
          .add_chunk(new_chunk_ukey);

        let mut movable_modules = Vec::with_capacity(run_modules.len());
        for module_id in run_modules {
          if !compilation
            .build_chunk_graph_artifact
            .chunk_graph
            .is_module_in_chunk(&module_id, orig_chunk_ukey)
          {
            continue;
          }
          if let Some(module) = compilation.module_by_identifier(&module_id)
            && module_chunk_condition(module.as_ref(), &new_chunk_ukey, compilation)
              .await?
              .is_some_and(|cond| !cond)
          {
            continue;
          }
          movable_modules.push(module_id);
        }

        if movable_modules.is_empty() {
          compilation
            .build_chunk_graph_artifact
            .chunk_graph
            .remove_chunk(&new_chunk_ukey);
          compilation
            .build_chunk_graph_artifact
            .chunk_by_ukey
            .remove(&new_chunk_ukey);
          continue;
        }

        let [Some(new_chunk), Some(orig_chunk)] = compilation
          .build_chunk_graph_artifact
          .chunk_by_ukey
          .get_many_mut([&new_chunk_ukey, &orig_chunk_ukey])
        else {
          unreachable!("chunks must exist during css import bisection");
        };
        orig_chunk.split(
          new_chunk,
          &mut compilation.build_chunk_graph_artifact.chunk_group_by_ukey,
        );
        *new_chunk.chunk_reason_mut() = Some("split chunk (css @import order)".to_string());
        if orig_chunk.filename_template().is_some() {
          new_chunk.set_filename_template(orig_chunk.filename_template().cloned());
        }
        if let Some(mut mutations) = compilation.incremental.mutations_write() {
          mutations.add(Mutation::ChunkSplit {
            from: orig_chunk_ukey,
            to: new_chunk_ukey,
          });
        }

        let chunk_graph = &mut compilation.build_chunk_graph_artifact.chunk_graph;
        chunk_graph.disconnect_chunks_and_modules(&[orig_chunk_ukey], &movable_modules);
        chunk_graph.connect_chunk_and_modules(new_chunk_ukey, &movable_modules);
        made_progress = true;
      }
    }

    if !made_progress {
      break;
    }
  }

  Ok(())
}

fn reorder_chunk_groups_and_mark_async(
  compilation: &mut Compilation,
  css_import_order: &CssImportOrderContext,
) {
  let group_ukeys: Vec<ChunkGroupUkey> = compilation
    .build_chunk_graph_artifact
    .chunk_group_by_ukey
    .keys()
    .copied()
    .collect();

  let mut updates: Vec<(ChunkGroupUkey, Vec<ChunkUkey>, bool)> = Vec::new();

  {
    let chunk_graph = &compilation.build_chunk_graph_artifact.chunk_graph;
    let chunk_group_by_ukey = &compilation.build_chunk_graph_artifact.chunk_group_by_ukey;

    for group_ukey in group_ukeys {
      let group = chunk_group_by_ukey.expect_get(&group_ukey);
      let n = group.chunks.len();
      if n <= 1 {
        continue;
      }

      let chunk_pos: FxHashMap<ChunkUkey, usize> = group
        .chunks
        .iter()
        .enumerate()
        .map(|(i, &c)| (c, i))
        .collect();

      let mut touched_chains: FxHashSet<usize> = FxHashSet::default();
      for &chunk_ukey in &group.chunks {
        for module_id in chunk_graph.get_chunk_modules_identifier(&chunk_ukey) {
          if let Some(positions) = css_import_order.module_positions.get(module_id) {
            for &(chain_idx, _) in positions {
              touched_chains.insert(chain_idx);
            }
          }
        }
      }
      if touched_chains.is_empty() {
        continue;
      }

      let mut sorted_chains: Vec<usize> = touched_chains.into_iter().collect();
      sorted_chains.sort_unstable();

      let mut edges: FxHashSet<(usize, usize)> = FxHashSet::default();
      let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
      let mut in_degree: Vec<usize> = vec![0; n];

      for chain_idx in sorted_chains {
        let chain = &css_import_order.chains[chain_idx];
        // Collect the sequence of chunk indices within this group along the chain.
        let mut chain_chunk_indices: Vec<usize> = Vec::new();
        for &module_id in &chain.modules {
          let mut matching: SmallVec<[usize; 2]> = chunk_graph
            .get_module_chunks(module_id)
            .iter()
            .filter_map(|c| chunk_pos.get(c).copied())
            .collect();
          if matching.is_empty() {
            continue;
          }
          matching.sort_unstable();
          for idx in matching {
            if chain_chunk_indices.last().copied() != Some(idx) {
              chain_chunk_indices.push(idx);
            }
          }
        }

        if chain_chunk_indices.len() < 2 {
          continue;
        }

        for pair in chain_chunk_indices.windows(2) {
          let (u, v) = (pair[0], pair[1]);
          if u != v && edges.insert((u, v)) {
            adj[u].push(v);
            in_degree[v] += 1;
          }
        }
      }

      if edges.is_empty() {
        continue;
      }

      let order = stable_kahn_sort(n, &adj, &mut in_degree);
      let new_chunks: Vec<ChunkUkey> = order.into_iter().map(|i| group.chunks[i]).collect();
      let mark_async = !group.is_initial();
      updates.push((group_ukey, new_chunks, mark_async));
    }
  }

  for (group_ukey, new_chunks, mark_async) in updates {
    let group = compilation
      .build_chunk_graph_artifact
      .chunk_group_by_ukey
      .expect_get_mut(&group_ukey);
    group.chunks = new_chunks;
    if mark_async {
      group.has_ordered_css_chunks = true;
    }
  }
}

/// Group an ordered sequence of CSS chain items contiguously without changing their
/// relative order, splitting whenever adding the next item would exceed `allow_max_size`
/// while keeping both prefix and remaining suffix >= `min_size`.
pub(crate) fn contiguous_split_indices(
  item_sizes: &[SplitChunkSizes],
  allow_max_size: &SplitChunkSizes,
  min_size: &SplitChunkSizes,
) -> Vec<(usize, usize)> {
  let n = item_sizes.len();
  if n == 0 {
    return Vec::new();
  }

  // Precompute suffix sizes so we can check whether the remaining tail satisfies `min_size`.
  let mut suffix_sizes: Vec<SplitChunkSizes> = vec![SplitChunkSizes::empty(); n + 1];
  for i in (0..n).rev() {
    let mut s = suffix_sizes[i + 1].clone();
    s.add_by(&item_sizes[i]);
    suffix_sizes[i] = s;
  }

  let mut ranges: Vec<(usize, usize)> = Vec::new();
  let mut start = 0usize;
  let mut current_size = SplitChunkSizes::empty();
  let mut queue: VecDeque<usize> = (0..n).collect();

  while let Some(i) = queue.pop_front() {
    if i == start {
      current_size = item_sizes[i].clone();
      continue;
    }

    let mut candidate_size = current_size.clone();
    candidate_size.add_by(&item_sizes[i]);

    let should_split = (current_size.bigger_than(allow_max_size)
      || candidate_size.bigger_than(allow_max_size))
      && !current_size.smaller_than(min_size)
      && !suffix_sizes[i].smaller_than(min_size);

    if should_split {
      ranges.push((start, i));
      start = i;
      current_size = item_sizes[i].clone();
    } else {
      current_size = candidate_size;
    }
  }

  ranges.push((start, n));
  ranges
}
