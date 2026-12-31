use std::{
  hash::{Hash, Hasher},
  ops::Deref,
  rc::Rc,
  sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
  },
};

use fixedbitset::FixedBitSet;
use futures::{
  FutureExt, StreamExt,
  channel::{mpsc, oneshot},
  future::join_all,
};
use itertools::{Either, Itertools};
use rayon::prelude::*;
use rspack_collections::SsoHashSet;
use rspack_core::{
  ChunkByUkey, ChunkUkey, Compilation, ExportsInfoArtifact, Module, ModuleIdentifier, SourceType,
  UsageKey,
};
use rspack_error::{Result, ToStringResultToRspackResultExt};
use rspack_util::{fx_hash::FxDashMap, tracing_preset::TRACING_BENCH_TARGET};
use rustc_hash::{FxHashMap, FxHashSet, FxHasher};
use smallvec::SmallVec;
use tokio::sync::OnceCell;
use tracing::instrument;

use super::{
  GroupRanking, ModuleGroupMap,
  intersections::{Intersection, collect_intersections},
};
use crate::{
  SplitChunksNameBatchFn, SplitChunksPlugin,
  common::{
    ChunkFilter, ModuleChunkMap, ModuleSizes, is_default_module_layer_filter,
    is_default_module_type_filter,
  },
  min_size::remove_min_size_violating_modules,
  module_group::{
    CandidateUpdate, ExactSharedSize, IndexedCacheGroup, ModuleGroup, ModuleGroupKey,
  },
  options::{
    cache_group::CacheGroup,
    cache_group_test::{CacheGroupTest, CacheGroupTestFnCtx},
    chunk_name::{ChunkNameGetter, ChunkNameGetterFnCtx},
  },
};

type ChunksKey = u64;

fn chunks_by_index(chunk_index_map: &FxHashMap<ChunkUkey, u32>) -> Vec<ChunkUkey> {
  // optimize_chunks assigns dense, one-based indices to the original chunks.
  let mut chunks = chunk_index_map.keys().copied().collect::<Vec<_>>();
  for (chunk, index) in chunk_index_map {
    chunks[*index as usize - 1] = *chunk;
  }
  chunks
}

#[derive(Clone)]
struct ChunkCombination {
  key: ChunksKey,
  data: Arc<ChunkCombinationData>,
}

struct ChunkCombinationData {
  chunks: FxHashSet<ChunkUkey>,
  bitmap: super::bitmap::ChunkBitmap,
}

impl ChunkCombination {
  fn new(
    key: ChunksKey,
    chunks: FxHashSet<ChunkUkey>,
    indices: &FxHashMap<ChunkUkey, u32>,
  ) -> Self {
    let mut bitmap = super::bitmap::ChunkBitmap::new(indices.len() + 1);
    for chunk in &chunks {
      bitmap.insert(indices[chunk] as usize);
    }
    Self {
      key,
      data: Arc::new(ChunkCombinationData { chunks, bitmap }),
    }
  }

  fn is_subset(&self, other: &Self) -> bool {
    self.data.bitmap.is_subset(&other.data.bitmap)
  }
}

struct PreparedCombinations {
  values: Vec<ChunkCombination>,
  original_len: usize,
  // Position of this row in the canonical (chunk count, key) order.
  original_index: usize,
}

impl PreparedCombinations {
  fn original(&self) -> &ChunkCombination {
    // Both indexes append the original after its subsets, before any intersections.
    &self.values[self.original_len - 1]
  }

  fn eligible_originals(&self, min_chunks: usize) -> &[ChunkCombination] {
    // Both subset indexes preserve ascending chunk count. Only groups with
    // a stricter minimum than the first subset need to search for the cutoff.
    let originals = self.get(false);
    if originals[0].len() >= min_chunks {
      return originals;
    }
    &originals[originals.partition_point(|candidate| candidate.len() < min_chunks)..]
  }

  fn get(&self, include_intersections: bool) -> &[ChunkCombination] {
    if include_intersections {
      &self.values
    } else {
      &self.values[..self.original_len]
    }
  }
}

struct CandidateRelations {
  intersections: Vec<Intersection>,
  originals: Vec<ChunksKey>,
}

pub(super) struct IntersectionPreparation<'a> {
  pub dedup_depth: u32,
  pub settings: Option<(usize, Vec<&'a CacheGroup>)>,
  pub native_matches: Option<&'a [FixedBitSet]>,
  pub module_sizes: &'a ModuleSizes,
  pub compilation: &'a Compilation,
}

impl IntersectionPreparation<'_> {
  fn use_direct_candidates(&self) -> bool {
    self.settings.as_ref().is_some_and(|(_, groups)| {
      groups
        .iter()
        .all(|group| matches!(group.chunk_filter, ChunkFilter::All))
    })
  }

  fn min_size_bound(&self) -> u64 {
    // Filtering can map different intersections to the same selected chunk
    // set. Their modules may pass minSize only after those candidates merge.
    // A bound on one unfiltered intersection cannot reject that final group.
    if !self.use_direct_candidates() {
      return 0;
    }
    self
      .settings
      .as_ref()
      .into_iter()
      .flat_map(|(_, groups)| groups)
      .flat_map(|group| group.min_size.values())
      .filter(|size| **size > 0.0)
      .map(|size| size.floor() as u64)
      .min()
      .unwrap_or(0)
  }

  fn matches_group_test(
    &self,
    groups: &[&CacheGroup],
    module: &ModuleIdentifier,
    module_index: usize,
  ) -> bool {
    // The stage bitmaps also include type and layer filters. They are
    // equivalent to the test-only bound when the same groups participate
    // and neither filter narrows the match.
    if let Some(matches) = self.native_matches
      && matches.len() == groups.len()
      && groups.iter().all(|group| {
        is_default_module_type_filter(&group.r#type) && is_default_module_layer_filter(&group.layer)
      })
    {
      return matches.iter().any(|set| set.contains(module_index));
    }

    let graph = self.compilation.get_module_graph();
    let item = graph
      .module_by_identifier(module)
      .expect("module should exist");
    // Native string/regexp tests are exact and independent of enumeration.
    // Callback tests remain possible matches, so no callback is called twice.
    groups.iter().any(|group| match &group.test {
      CacheGroupTest::String(test) => item
        .name_for_condition()
        .is_some_and(|name| name.starts_with(test)),
      CacheGroupTest::RegExp(test) => item
        .name_for_condition()
        .is_some_and(|name| test.test(&name)),
      CacheGroupTest::Fn(_) | CacheGroupTest::Enabled => true,
    })
  }

  fn module_size_bound(&self, module: &ModuleIdentifier, module_index: usize) -> u64 {
    let Some((_, groups)) = &self.settings else {
      return u64::MAX;
    };
    if !self.matches_group_test(groups, module, module_index) {
      return 0;
    }
    let sizes = self
      .module_sizes
      .get(module)
      .expect("module should have sizes");
    // A source without a positive threshold, or a module without source types,
    // can survive minSize with arbitrarily few bytes. Do not prune its branch.
    if sizes.is_empty()
      || sizes.iter().any(|(ty, size)| {
        !size.is_finite()
          || *size < 0.0
          || groups.iter().any(|group| {
            let minimum = group.min_size.get(ty).copied().unwrap_or_default();
            minimum.is_nan() || minimum <= 0.0
          })
      })
    {
      return u64::MAX;
    }
    // Round every contribution upward and the threshold downward. Summing all
    // source types and duplicate used-export occurrences is a conservative
    // upper bound for an unfiltered candidate; group tests can only remove
    // contributions. min_size_bound disables pruning when chunks are filtered.
    sizes
      .values()
      .fold(0u64, |total, size| total.saturating_add(size.ceil() as u64))
  }
}

impl Deref for ChunkCombination {
  type Target = FxHashSet<ChunkUkey>;

  fn deref(&self) -> &Self::Target {
    &self.data.chunks
  }
}

struct SelectedChunksCacheEntry {
  combination: Arc<ChunkCombinationData>,
  selected: Arc<OnceCell<FxHashSet<ChunkUkey>>>,
}

type SelectedChunksCache = FxDashMap<(u32, ChunksKey), Vec<SelectedChunksCacheEntry>>;

enum SelectedChunks<'a> {
  All(&'a ChunkCombination),
  Filtered(Vec<ChunkUkey>),
}

impl SelectedChunks<'_> {
  fn len(&self) -> usize {
    match self {
      Self::All(chunks) => chunks.len(),
      Self::Filtered(chunks) => chunks.len(),
    }
  }

  fn iter(&self) -> impl Iterator<Item = &ChunkUkey> {
    match self {
      Self::All(chunks) => Either::Left(chunks.iter()),
      Self::Filtered(chunks) => Either::Right(chunks.iter()),
    }
  }

  fn key(&self) -> Option<ChunksKey> {
    match self {
      Self::All(chunks) => Some(chunks.key),
      Self::Filtered(_) => None,
    }
  }
}

/// If a module meets requirements of a `ModuleGroup`. We consider the `Module` and the `CacheGroup`
/// to be a `MatchedItem`, which are consumed later to calculate `ModuleGroup`.
struct MatchedItem<'a> {
  module: &'a dyn Module,
  cache_group_index: u32,
  cache_group: &'a CacheGroup,
  selected_chunks: SelectedChunks<'a>,
}

struct PendingNameRequest {
  module: ModuleIdentifier,
  chunks: Vec<ChunkUkey>,
  cache_group_position: usize,
  response: Option<oneshot::Sender<Option<String>>>,
}

// Keep each N-API payload bounded while amortizing the fixed cost of crossing into JavaScript.
const JS_CHUNK_NAME_BATCH_SIZE: usize = 128;
const PARALLEL_MODULE_GROUP_THRESHOLD: usize = 1024;

async fn process_name_requests(
  mut receiver: mpsc::UnboundedReceiver<PendingNameRequest>,
  cache_groups: &[IndexedCacheGroup<'_>],
  name_batch_getters: &[Option<SplitChunksNameBatchFn>],
  compilation: &Compilation,
) -> Result<()> {
  let module_graph = compilation.get_module_graph();

  while let Some(first_request) = receiver.next().await {
    let mut requests = Vec::with_capacity(JS_CHUNK_NAME_BATCH_SIZE);
    requests.push(first_request);
    while requests.len() < JS_CHUNK_NAME_BATCH_SIZE
      && let Ok(request) = receiver.try_recv()
    {
      requests.push(request);
    }

    let mut run_start = 0;
    while run_start < requests.len() {
      let cache_group_position = requests[run_start].cache_group_position;
      let mut run_end = run_start + 1;
      while run_end < requests.len()
        && requests[run_end].cache_group_position == cache_group_position
      {
        run_end += 1;
      }

      let indexed_cache_group = &cache_groups[cache_group_position];
      let cache_group = indexed_cache_group.cache_group;
      let get_name = name_batch_getters
        .get(indexed_cache_group.cache_group_index as usize)
        .and_then(Option::as_ref)
        .expect("pending name request should use a batch name callback");
      let contexts = requests[run_start..run_end]
        .iter()
        .map(|request| ChunkNameGetterFnCtx {
          module: module_graph
            .module_by_identifier(&request.module)
            .expect("should have module")
            .as_ref(),
          compilation,
          chunks: &request.chunks,
          cache_group_key: &cache_group.key,
        })
        .collect();
      let names = get_name(contexts).await?;
      debug_assert_eq!(names.len(), run_end - run_start);

      for (request, name) in requests[run_start..run_end].iter_mut().zip(names) {
        if let Some(response) = request.response.take() {
          let _ = response.send(name);
        }
      }
      run_start = run_end;
    }
  }

  Ok(())
}

fn get_key<I: Iterator<Item = ChunkUkey>>(
  chunks: I,
  chunk_index_map: &FxHashMap<ChunkUkey, u32>,
) -> ChunksKey {
  let mut sorted_chunk_ukeys = chunks
    .map(|chunk| {
      // Increment each chunk index by 1 to avoid hashing the value 0 with FxHasher, which would always return a hash of 0
      *chunk_index_map
        .get(&chunk)
        .expect("should already have index for chunk ukey")
    })
    .collect::<Vec<_>>();
  sorted_chunk_ukeys.sort_unstable();
  let mut hasher = FxHasher::default();
  for chunk_ukey in sorted_chunk_ukeys {
    chunk_ukey.hash(&mut hasher);
  }
  hasher.finish()
}

enum NamedUsage {
  Original,
  // An empty slice means usage split the module but no partition met minChunks.
  Partitions(Box<[FxHashSet<ChunkUkey>]>),
}

#[derive(Default)]
pub(crate) struct Combinator {
  single_runtime: bool,
  named_usage_snapshot: Vec<NamedUsage>,
  combinations: FxHashMap<ChunksKey, PreparedCombinations>,
  used_exports_combinations: FxHashMap<ChunksKey, PreparedCombinations>,
  non_used_exports_chunks_keys: Vec<Option<ChunksKey>>,
  grouped_by_exports: Vec<Vec<ChunksKey>>,
  non_used_exports_candidates: Option<CandidateRelations>,
  used_exports_candidates: Option<CandidateRelations>,
}

enum ChunkCombinations<'a> {
  Slice(&'a [ChunkCombination]),
  UsedExports {
    keys: &'a [ChunksKey],
    combinations: &'a FxHashMap<ChunksKey, PreparedCombinations>,
    include_intersections: bool,
  },
}

enum ChunkCombinationsIter<'a> {
  Slice(std::slice::Iter<'a, ChunkCombination>),
  UsedExports {
    keys: std::slice::Iter<'a, ChunksKey>,
    combinations: &'a FxHashMap<ChunksKey, PreparedCombinations>,
    current: std::slice::Iter<'a, ChunkCombination>,
    include_intersections: bool,
  },
}

impl<'a> Iterator for ChunkCombinationsIter<'a> {
  type Item = &'a ChunkCombination;

  fn next(&mut self) -> Option<Self::Item> {
    match self {
      Self::Slice(values) => values.next(),
      Self::UsedExports {
        keys,
        combinations,
        current,
        include_intersections,
      } => loop {
        if let Some(value) = current.next() {
          return Some(value);
        }
        *current = combinations
          .get(keys.next()?)
          .expect("prepared chunk set")
          .get(*include_intersections)
          .iter();
      },
    }
  }
}

impl ChunkCombinations<'_> {
  fn iter(&self) -> ChunkCombinationsIter<'_> {
    match self {
      Self::Slice(values) => ChunkCombinationsIter::Slice(values.iter()),
      Self::UsedExports {
        keys,
        combinations,
        include_intersections,
      } => ChunkCombinationsIter::UsedExports {
        keys: keys.iter(),
        combinations,
        current: [].iter(),
        include_intersections: *include_intersections,
      },
    }
  }
}

#[derive(Clone, Default)]
struct DirectGroupRow {
  modules: Vec<usize>,
  size: u64,
}

impl Combinator {
  fn candidates(&self, used_exports: bool) -> Option<&CandidateRelations> {
    if used_exports {
      self.used_exports_candidates.as_ref()
    } else {
      self.non_used_exports_candidates.as_ref()
    }
  }

  fn prepare_original_groups(
    &self,
    indexed: &IndexedCacheGroup<'_>,
    matches: &FixedBitSet,
    all_modules: &[ModuleIdentifier],
    module_chunks: &[SsoHashSet<ChunkUkey>],
    row_slots: &mut Vec<usize>,
  ) -> Vec<(ModuleGroupKey, ModuleGroup)> {
    struct MatchedRow<'a> {
      combinations: &'a PreparedCombinations,
      modules: SmallVec<[usize; 4]>,
    }

    struct OriginalCandidate<'a> {
      combination: &'a ChunkCombination,
      support: SmallVec<[&'a [usize]; 4]>,
    }

    let cache_group = indexed.cache_group;
    let min_chunks = (cache_group.min_chunks as usize).max(1);
    let row_count = self.combinations.len();
    // Check actual membership before resolving the key, which can collide.
    let mut matched = matches
      .ones()
      .filter(|&i| module_chunks[i].len() >= min_chunks)
      .map(|i| (i, self.get_non_used_exports_combs(i)));

    // For small graphs, a few extra insertions are cheaper than grouping
    // modules by row and scheduling parallel work for each cache group.
    const MIN_SPARSE_VISITS: usize = 32;
    // Unrelated rows can make even a busy group look sparse. Limit serial
    // hash insertions before switching to shared rows and parallel assembly.
    const MAX_SPARSE_VISITS: usize = 512;
    let budget = row_count.clamp(MIN_SPARSE_VISITS, MAX_SPARSE_VISITS);
    // Other groups at this priority can have a lower minChunks. Count only
    // the subsets this group will actually visit in the sparse loop.
    // Buffer through the first over-budget module so neither path rescans hits.
    let mut prefix = SmallVec::<[_; 4]>::new();
    let remaining = matched.try_fold(budget, |budget, (i, combinations)| {
      prefix.push((i, combinations));
      budget.checked_sub(combinations.eligible_originals(min_chunks).len())
    });
    if prefix.is_empty() {
      return Vec::new();
    }

    // Sparse cache groups can touch just one of thousands of original rows.
    // Build only their hits in module order and avoid a parallel scan per group.
    if remaining.is_some() {
      let mut groups = FxHashMap::default();
      for (module_index, combinations) in prefix {
        for combination in combinations.eligible_originals(min_chunks) {
          let key = ModuleGroupKey::Anonymous {
            cache_group_index: indexed.cache_group_index,
            chunks_key: combination.key,
          };
          groups
            .entry(key)
            .or_insert_with(|| ModuleGroup::new(None, indexed.cache_group_index, cache_group))
            .add_module_with_shared_chunks(all_modules[module_index], combination.iter().copied());
        }
      }
      return groups.into_iter().collect();
    }

    // Reuse one index across both passes and all groups at this priority.
    // A slot can be stale, so verify the row in the current compact vector
    // before using it. This avoids clearing or scanning the full graph.
    row_slots.resize(row_count, 0);
    let mut matched_rows = Vec::<MatchedRow<'_>>::new();
    for (module_index, combinations) in prefix.into_iter().chain(matched) {
      let index = combinations.original_index;
      let slot = &mut row_slots[index];
      if matched_rows
        .get(*slot)
        .is_none_or(|row| row.combinations.original_index != index)
      {
        *slot = matched_rows.len();
        matched_rows.push(MatchedRow {
          combinations,
          modules: SmallVec::new(),
        });
      }
      matched_rows[*slot].modules.push(module_index);
    }

    // Each candidate borrows whole buckets. Merging their sorted module
    // indices below preserves module order regardless of row discovery order.
    let mut candidates = Vec::<OriginalCandidate<'_>>::with_capacity(matched_rows.len());
    for row in &matched_rows {
      for combination in row.combinations.eligible_originals(min_chunks) {
        let slot = &mut row_slots[self.combinations[&combination.key].original_index];
        if candidates
          .get(*slot)
          .is_none_or(|candidate| candidate.combination.key != combination.key)
        {
          *slot = candidates.len();
          candidates.push(OriginalCandidate {
            combination,
            support: SmallVec::new(),
          });
        }
        candidates[*slot].support.push(row.modules.as_slice());
      }
    }

    let build_group = |candidate: OriginalCandidate<'_>| {
      let OriginalCandidate {
        combination,
        support,
      } = candidate;
      let mut group = ModuleGroup::new(None, indexed.cache_group_index, cache_group);
      // Insert in module order without reserving/rebuilding the hash set:
      // size totals are accumulated in its iteration order later.
      let insert_module = |&module: &usize| {
        group.modules.insert(all_modules[module]);
      };
      match support.as_slice() {
        [row] => row.iter().for_each(insert_module),
        [first, second] => first.iter().merge(second.iter()).for_each(insert_module),
        [first, second, third] => first
          .iter()
          .merge(second.iter())
          .merge(third.iter())
          .for_each(insert_module),
        _ => support
          .iter()
          .map(|row| row.iter())
          .kmerge()
          .for_each(insert_module),
      }
      group.chunks.extend(combination.iter().copied());
      let key = ModuleGroupKey::Anonymous {
        cache_group_index: indexed.cache_group_index,
        chunks_key: combination.key,
      };
      (key, group)
    };
    // A large number of modules can still contribute to a single candidate.
    // There is no work to distribute across workers in that case.
    if candidates.len() <= 1 {
      candidates.into_iter().map(build_group).collect()
    } else {
      candidates.into_par_iter().map(build_group).collect()
    }
  }

  fn prepare_direct_groups(
    &self,
    indexed: &IndexedCacheGroup<'_>,
    matches: &[AtomicBool],
    all_modules: &[ModuleIdentifier],
    chunks_by_index: &[ChunkUkey],
    module_sizes: &ModuleSizes,
  ) -> Vec<(ModuleGroupKey, ModuleGroup)> {
    let cache_group = indexed.cache_group;
    let candidates = self
      .candidates(cache_group.used_exports)
      .expect("direct candidate relations");
    let rows: FxHashMap<_, _> = candidates
      .originals
      .iter()
      .enumerate()
      .map(|(i, key)| (*key, i))
      .collect();
    let mut modules_by_row = vec![DirectGroupRow::default(); rows.len()];
    // Each module can occur at most once without used-export partitions. A
    // u32 size times at most 2^21 modules fits in the exact integer f64 range.
    let mut exact_sizes = !cache_group.used_exports && matches.len() <= 1 << 21;
    let mut source_type: Option<SourceType> = None;
    for (module, matched) in matches.iter().enumerate() {
      if !matched.load(Ordering::Relaxed) {
        continue;
      }
      if cache_group.used_exports {
        for key in &self.grouped_by_exports[module] {
          if let Some(row) = rows.get(key) {
            modules_by_row[*row].modules.push(module);
          }
        }
      } else if let Some(key) = self.non_used_exports_chunks_keys[module]
        && let Some(row) = rows.get(&key)
      {
        let row = &mut modules_by_row[*row];
        row.modules.push(module);
        if exact_sizes {
          match module_sizes[&all_modules[module]].single_exact_integer() {
            Some((ty, size)) if *source_type.get_or_insert(ty) == ty => row.size += size,
            _ => exact_sizes = false,
          }
        }
      }
    }
    candidates
      .intersections
      .par_iter()
      .filter_map(|Intersection { chunks, support }| {
        if chunks.len() < cache_group.min_chunks as usize {
          return None;
        }
        let mut group = ModuleGroup::new(None, indexed.cache_group_index, cache_group);
        // These rows and module keys belong to the current priority snapshot.
        // Candidate support already proves containment; no per-module chunk scan
        // is needed, and synthesized candidates never need an expanded cache row.
        let mut total = 0;
        for row in support {
          let row = &modules_by_row[*row];
          group.modules.extend(
            row
              .modules
              .iter()
              .copied()
              .map(|module| all_modules[module]),
          );
          total += row.size;
        }
        if group.modules.is_empty() {
          return None;
        }
        // Without used-export partitions, each module belongs to one original
        // row. The support contains each row once. Nonnegative integers with
        // a total <= 2^53 add exactly in any order, including the group's
        // original hash-set iteration order. All other cases accumulate as before.
        if exact_sizes && let Some(ty) = source_type {
          group.set_initial_size_hint(ty, total);
        }
        group.chunks.extend(
          chunks
            .iter()
            .map(|index| chunks_by_index[*index as usize - 1]),
        );
        // Candidate indices are already sorted. Hash them in the same order
        // as get_key without mapping back and allocating another sorted copy.
        let mut hasher = FxHasher::default();
        for chunk in chunks {
          chunk.hash(&mut hasher);
        }
        let key = ModuleGroupKey::Anonymous {
          cache_group_index: indexed.cache_group_index,
          chunks_key: hasher.finish(),
        };
        Some((key, group))
      })
      .collect()
  }

  // Querying a prepared set does not enumerate, hash its chunks or allocate a result Vec.
  fn get_non_used_exports_combs(&self, module_index: usize) -> &PreparedCombinations {
    let key = self.non_used_exports_chunks_keys[module_index].expect("prepared module chunk key");
    self.combinations.get(&key).expect("prepared combinations")
  }

  fn has_single_runtime(
    module_chunks: &SsoHashSet<ChunkUkey>,
    chunk_by_ukey: &ChunkByUkey,
  ) -> bool {
    module_chunks.len() <= 1
      || module_chunks
        .iter()
        .map(|chunk| chunk_by_ukey.expect_get(chunk).runtime())
        .all_equal()
  }

  fn group_chunks_by_exports(
    module_identifier: &ModuleIdentifier,
    module_chunks: &SsoHashSet<ChunkUkey>,
    exports_info_artifact: &ExportsInfoArtifact,
    chunk_by_ukey: &ChunkByUkey,
    chunk_index_map: &FxHashMap<ChunkUkey, u32>,
    single_runtime: bool,
  ) -> Vec<ChunkCombination> {
    if module_chunks.is_empty() {
      return Vec::new();
    }
    // A module's usage key only depends on the runtime. Keep the same chunk
    // insertion order as the grouping loop for function-valued cache groups.
    if single_runtime || Self::has_single_runtime(module_chunks, chunk_by_ukey) {
      let mut chunks = FxHashSet::default();
      for chunk in module_chunks.iter() {
        chunks.insert(*chunk);
      }
      return vec![ChunkCombination::new(
        get_key(module_chunks.iter().copied(), chunk_index_map),
        chunks,
        chunk_index_map,
      )];
    }

    Self::usage_partitions(
      module_identifier,
      module_chunks,
      exports_info_artifact,
      chunk_by_ukey,
    )
    .map(|chunks| {
      ChunkCombination::new(
        get_key(chunks.iter().copied(), chunk_index_map),
        chunks,
        chunk_index_map,
      )
    })
    .collect()
  }

  fn usage_partitions(
    module_identifier: &ModuleIdentifier,
    module_chunks: &SsoHashSet<ChunkUkey>,
    exports_info_artifact: &ExportsInfoArtifact,
    chunk_by_ukey: &ChunkByUkey,
  ) -> impl ExactSizeIterator<Item = FxHashSet<ChunkUkey>> {
    let exports_info = exports_info_artifact.get_exports_info_data(module_identifier);
    let mut grouped_by_used_exports: FxHashMap<Rc<UsageKey>, FxHashSet<ChunkUkey>> =
      Default::default();
    let mut runtime_usage_map = FxHashMap::default();
    for chunk_ukey in module_chunks.iter().copied() {
      let chunk = chunk_by_ukey.expect_get(&chunk_ukey);
      let runtime = chunk.runtime();
      let usage_key = runtime_usage_map
        .entry(runtime.bits())
        .or_insert_with(|| Rc::new(exports_info.get_usage_key(Some(runtime))))
        .clone();

      grouped_by_used_exports
        .entry(usage_key)
        .or_default()
        .insert(chunk_ukey);
    }

    grouped_by_used_exports.into_values()
  }

  fn named_usage(
    module: &ModuleIdentifier,
    chunks: &SsoHashSet<ChunkUkey>,
    exports_info_artifact: &ExportsInfoArtifact,
    chunk_by_ukey: &ChunkByUkey,
    min_chunks: usize,
  ) -> NamedUsage {
    if chunks.len() < min_chunks || Self::has_single_runtime(chunks, chunk_by_ukey) {
      return NamedUsage::Original;
    }
    let partitions = Self::usage_partitions(module, chunks, exports_info_artifact, chunk_by_ukey);
    if partitions.len() == 1 {
      return NamedUsage::Original;
    }
    NamedUsage::Partitions(
      partitions
        .filter(|chunks| chunks.len() >= min_chunks)
        .collect(),
    )
  }

  fn get_combinations(
    &self,
    module_index: usize,
    used_exports: bool,
    include_intersections: bool,
  ) -> ChunkCombinations<'_> {
    if used_exports {
      ChunkCombinations::UsedExports {
        keys: &self.grouped_by_exports[module_index],
        combinations: &self.used_exports_combinations,
        include_intersections,
      }
    } else {
      ChunkCombinations::Slice(
        self
          .get_non_used_exports_combs(module_index)
          .get(include_intersections),
      )
    }
  }

  // Build the original-subset index once for this priority snapshot.
  fn index_original_sets(
    combinations: &mut FxHashMap<ChunksKey, PreparedCombinations>,
    chunk_sets_by_count: &[ChunkCombination],
  ) {
    debug_assert!(combinations.is_empty());
    if chunk_sets_by_count.len() >= 128 {
      Self::index_original_sets_from_postings(combinations, chunk_sets_by_count);
      return;
    }
    let rows = chunk_sets_by_count
      .par_iter()
      .enumerate()
      .map(|(original_index, set)| {
        let mut values = chunk_sets_by_count
          .iter()
          .take_while(|candidate| candidate.len() < set.len())
          .filter(|candidate| candidate.is_subset(set))
          .cloned()
          .collect::<Vec<_>>();
        values.push(set.clone());
        (
          set.key,
          PreparedCombinations {
            original_len: values.len(),
            original_index,
            values,
          },
        )
      })
      .collect::<Vec<_>>();
    combinations.extend(rows);
  }

  fn index_original_sets_from_postings(
    combinations: &mut FxHashMap<ChunksKey, PreparedCombinations>,
    originals: &[ChunkCombination],
  ) {
    let mut postings: FxHashMap<ChunkUkey, Vec<usize>> = FxHashMap::default();
    for (index, set) in originals.iter().enumerate() {
      for chunk in set.iter() {
        postings.entry(*chunk).or_default().push(index);
      }
    }
    // Every superset must contain the rarest chunk of this original. Check
    // only those rows instead of testing every smaller/larger pair in the graph.
    let supersets = originals
      .par_iter()
      .map(|set| {
        let Some(anchor) = set.iter().min_by_key(|chunk| postings[chunk].len()) else {
          return originals
            .iter()
            .enumerate()
            .filter_map(|(index, superset)| (!superset.is_empty()).then_some(index))
            .collect::<Vec<_>>();
        };
        postings[anchor]
          .iter()
          .copied()
          .filter(|index| {
            let superset = &originals[*index];
            set.len() < superset.len() && set.is_subset(superset)
          })
          .collect::<Vec<_>>()
      })
      .collect::<Vec<_>>();
    let mut subsets = vec![vec![]; originals.len()];
    // Transpose in original order so each cached row keeps the same iteration
    // order as the full scan, independently of parallel discovery scheduling.
    for (subset, supersets) in supersets.into_iter().enumerate() {
      for superset in supersets {
        subsets[superset].push(subset);
      }
    }
    combinations.extend(
      subsets
        .into_par_iter()
        .enumerate()
        .map(|(index, subsets)| {
          let mut values = Vec::with_capacity(subsets.len() + 1);
          values.extend(subsets.into_iter().map(|subset| originals[subset].clone()));
          values.push(originals[index].clone());
          (
            originals[index].key,
            PreparedCombinations {
              original_len: values.len(),
              original_index: index,
              values,
            },
          )
        })
        .collect::<Vec<_>>(),
    );
  }

  fn prepare_combinations(
    combinations: &mut FxHashMap<ChunksKey, PreparedCombinations>,
    mut chunk_sets_by_count: Vec<ChunkCombination>,
    chunk_set_size_bounds: FxHashMap<ChunksKey, u64>,
    chunk_index_map: &FxHashMap<ChunkUkey, u32>,
    preparation: &IntersectionPreparation<'_>,
  ) -> Option<CandidateRelations> {
    // Both indexing paths retain candidates in this order.
    chunk_sets_by_count.sort_unstable_by_key(|set| (set.len(), set.key));
    let Some((min_chunks, _)) = &preparation.settings else {
      Self::index_original_sets(combinations, &chunk_sets_by_count);
      return None;
    };
    let original_sets = chunk_sets_by_count
      .iter()
      .map(|set| {
        let mut chunks = set
          .iter()
          .map(|chunk| *chunk_index_map.get(chunk).expect("chunk should have index"))
          .collect::<Vec<_>>();
        chunks.sort_unstable();
        chunks
      })
      .collect::<Vec<_>>();
    let intersections = collect_intersections(
      &original_sets,
      &chunk_sets_by_count
        .iter()
        .map(|set| chunk_set_size_bounds[&set.key])
        .collect::<Vec<_>>(),
      preparation.min_size_bound(),
      *min_chunks,
      preparation.dedup_depth,
    );
    Self::index_original_sets(combinations, &chunk_sets_by_count);
    if intersections.is_empty() {
      return None;
    }
    if preparation.use_direct_candidates() {
      return Some(CandidateRelations {
        intersections,
        originals: chunk_sets_by_count.iter().map(|set| set.key).collect(),
      });
    }
    let chunks_by_index = chunks_by_index(chunk_index_map);
    for Intersection { chunks, support } in intersections {
      let chunks: FxHashSet<_> = chunks
        .iter()
        .map(|index| chunks_by_index[*index as usize - 1])
        .collect();
      let key = get_key(chunks.iter().copied(), chunk_index_map);
      // Original entries are always retained. Check key collisions once when
      // preparing candidates, rather than in every module's combination query.
      if combinations.contains_key(&key) {
        continue;
      }
      let intersection = ChunkCombination::new(key, chunks, chunk_index_map);
      for superset in support {
        combinations
          .get_mut(&chunk_sets_by_count[superset].key)
          .expect("prepared original")
          .values
          .push(intersection.clone());
      }
    }
    None
  }

  pub(super) fn prepare_group_by_chunks(
    &mut self,
    all_modules: &[ModuleIdentifier],
    module_chunks: &[SsoHashSet<ChunkUkey>],
    chunk_index_map: &FxHashMap<ChunkUkey, u32>,
    min_chunks: usize,
    intersection_preparation: IntersectionPreparation<'_>,
  ) {
    let intersection_min_chunks = intersection_preparation
      .settings
      .as_ref()
      .map(|(min_chunks, _)| *min_chunks);
    self.non_used_exports_chunks_keys = all_modules
      .par_iter()
      .enumerate()
      .map(|(module_index, _)| {
        let chunks = module_chunks
          .get(module_index)
          .expect("should have module chunks");
        if chunks.is_empty() || chunks.len() < min_chunks {
          None
        } else {
          Some(get_key(chunks.iter().copied(), chunk_index_map))
        }
      })
      .collect::<Vec<_>>();

    let mut chunk_sets_in_graph = FxHashMap::with_capacity_and_hasher(
      self.non_used_exports_chunks_keys.len(),
      Default::default(),
    );
    let mut chunk_set_size_bounds = FxHashMap::<ChunksKey, u64>::default();
    for (module_index, chunk_key) in self
      .non_used_exports_chunks_keys
      .iter()
      .enumerate()
      .filter_map(|(module_index, chunk_key)| chunk_key.map(|chunk_key| (module_index, chunk_key)))
    {
      if intersection_min_chunks.is_some() {
        let size =
          intersection_preparation.module_size_bound(&all_modules[module_index], module_index);
        let total = chunk_set_size_bounds.entry(chunk_key).or_default();
        *total = total.saturating_add(size);
      }
      chunk_sets_in_graph.entry(chunk_key).or_insert_with(|| {
        ChunkCombination::new(
          chunk_key,
          module_chunks
            .get(module_index)
            .expect("module chunks")
            .iter()
            .copied()
            .collect(),
          chunk_index_map,
        )
      });
    }

    self.non_used_exports_candidates = Self::prepare_combinations(
      &mut self.combinations,
      chunk_sets_in_graph.into_values().collect(),
      chunk_set_size_bounds,
      chunk_index_map,
      &intersection_preparation,
    );
  }

  pub(super) fn prepare_group_by_used_exports(
    &mut self,
    all_modules: &[ModuleIdentifier],
    module_chunks: &[SsoHashSet<ChunkUkey>],
    chunk_index_map: &FxHashMap<ChunkUkey, u32>,
    min_chunks: usize,
    cache_groups: &[IndexedCacheGroup<'_>],
    intersection_preparation: IntersectionPreparation<'_>,
  ) {
    let compilation = intersection_preparation.compilation;
    let exports_info_artifact = &compilation.exports_info_artifact;
    let chunk_by_ukey = &compilation.build_chunk_graph_artifact.chunk_by_ukey;
    let intersection_min_chunks = intersection_preparation
      .settings
      .as_ref()
      .map(|(min_chunks, _)| *min_chunks);
    // Only original chunks participate, even after earlier priorities split out new chunks.
    let single_runtime = chunk_index_map
      .keys()
      .map(|chunk| chunk_by_ukey.expect_get(chunk).runtime())
      .all_equal();
    self.single_runtime = single_runtime;
    let needs_subsets = cache_groups
      .iter()
      .any(|group| group.cache_group.used_exports && group.direct_name().is_none());
    if !needs_subsets {
      // Callbacks in any group at this priority can change exports info. Freeze
      // just the partitions for fixed names, without building a subset index.
      if !single_runtime && !SplitChunksPlugin::can_prepare_native_cache_groups(cache_groups) {
        self.named_usage_snapshot = all_modules
          .par_iter()
          .zip(module_chunks)
          .map(|(module, chunks)| {
            Self::named_usage(
              module,
              chunks,
              exports_info_artifact,
              chunk_by_ukey,
              min_chunks,
            )
          })
          .collect();
      }
      return;
    }
    let (grouped_by_exports, used_exports_chunks): (Vec<_>, Vec<_>) = all_modules
      .par_iter()
      .enumerate()
      .map(|(module_index, module)| {
        let chunks = module_chunks
          .get(module_index)
          .expect("should have module chunks");
        // Usage grouping and intersections can only shrink a chunk set.
        if chunks.len() < min_chunks {
          return (Vec::new(), Vec::new());
        }
        let grouped_chunks = Self::group_chunks_by_exports(
          module,
          chunks,
          exports_info_artifact,
          chunk_by_ukey,
          chunk_index_map,
          single_runtime,
        );
        let mut grouped_chunks_key = Vec::with_capacity(grouped_chunks.len());
        let mut used_exports_chunks = Vec::with_capacity(grouped_chunks.len());
        for chunks in grouped_chunks {
          if chunks.len() < min_chunks {
            continue;
          }
          grouped_chunks_key.push(chunks.key);
          used_exports_chunks.push(chunks);
        }
        (grouped_chunks_key, used_exports_chunks)
      })
      .unzip();

    self.grouped_by_exports = grouped_by_exports;

    let mut used_exports_chunk_sets_in_graph = FxHashSet::default();
    let mut used_exports_chunk_sets_by_count = Vec::<ChunkCombination>::default();
    let mut chunk_set_size_bounds = FxHashMap::<ChunksKey, u64>::default();
    for (module_index, used_exports_chunks) in used_exports_chunks.into_iter().enumerate() {
      for chunks in used_exports_chunks {
        let chunk_key = chunks.key;
        if intersection_min_chunks.is_some() {
          let size =
            intersection_preparation.module_size_bound(&all_modules[module_index], module_index);
          let total = chunk_set_size_bounds.entry(chunk_key).or_default();
          *total = total.saturating_add(size);
        }
        if used_exports_chunk_sets_in_graph.insert(chunk_key) {
          used_exports_chunk_sets_by_count.push(chunks);
        }
      }
    }

    self.used_exports_candidates = Self::prepare_combinations(
      &mut self.used_exports_combinations,
      used_exports_chunk_sets_by_count,
      chunk_set_size_bounds,
      chunk_index_map,
      &intersection_preparation,
    );
  }
}

fn is_native_cache_group(group: &crate::CacheGroup) -> bool {
  group.layer.native().is_some()
    && !matches!(group.test, CacheGroupTest::Fn(_))
    && !group.chunk_filter.is_func()
    && !matches!(group.name, ChunkNameGetter::Fn(_))
}

fn order_module_groups(mut groups: Vec<(ModuleGroupKey, ModuleGroup)>) -> ModuleGroupMap {
  groups.sort_by(|a, b| a.0.cmp(&b.0));
  let mut ordered = ModuleGroupMap::with_capacity_and_hasher(groups.len(), Default::default());
  ordered.extend(groups);
  ordered
}

impl SplitChunksPlugin {
  fn can_prepare_native_cache_groups(cache_groups: &[IndexedCacheGroup<'_>]) -> bool {
    cache_groups
      .iter()
      .all(|indexed| !indexed.has_name_batch_getter && is_native_cache_group(indexed.cache_group))
  }

  pub(crate) fn prepare_native_cache_group_matches(
    &self,
    all_modules: &[ModuleIdentifier],
    module_chunks: &[SsoHashSet<ChunkUkey>],
    stages: &[&[IndexedCacheGroup<'_>]],
    compilation: &Compilation,
  ) -> Vec<Option<Vec<FixedBitSet>>> {
    let eligible = stages
      .iter()
      .map(|groups| {
        Self::can_prepare_native_cache_groups(groups)
          && groups
            .iter()
            .all(|indexed| !matches!(indexed.cache_group.test, CacheGroupTest::Enabled))
      })
      .collect::<Vec<_>>();
    let allocate_matches = |len| {
      stages
        .iter()
        .zip(&eligible)
        .map(|(groups, &eligible)| {
          eligible.then(|| {
            groups
              .iter()
              .map(|_| FixedBitSet::with_capacity(len))
              .collect::<Vec<_>>()
          })
        })
        .collect::<Vec<_>>()
    };
    // Priorities only remove original memberships. A module below every
    // native group's minimum can never qualify, even at a later priority.
    let Some(min_chunks) = stages
      .iter()
      .zip(&eligible)
      .filter(|(_, eligible)| **eligible)
      .flat_map(|(groups, _)| groups.iter())
      .map(|indexed| indexed.cache_group.min_chunks as usize)
      .min()
    else {
      return allocate_matches(all_modules.len());
    };

    // Retest each group's own minimum against the remaining chunks later.
    let module_graph = compilation.get_module_graph();
    let modules_per_job = all_modules
      .len()
      .div_ceil(rayon::current_num_threads())
      .max(1);
    let matched_chunks = all_modules
      .par_chunks(modules_per_job)
      .zip(module_chunks.par_chunks(modules_per_job))
      .map(|(modules, chunks)| {
        let mut matches = allocate_matches(modules.len());
        for (module_index, identifier) in modules.iter().enumerate() {
          if chunks[module_index].len() < min_chunks {
            continue;
          }
          let module = module_graph
            .module_by_identifier(identifier)
            .expect("should have module");
          let mut name_for_condition = None;
          for (groups, matched) in stages.iter().zip(&mut matches) {
            if let Some(matched) = matched {
              for (indexed, modules) in groups.iter().zip(matched) {
                let cache_group = indexed.cache_group;
                if !is_default_module_type_filter(&cache_group.r#type)
                  && !(cache_group.r#type)(module.as_ref())
                {
                  continue;
                }
                if !is_default_module_layer_filter(&cache_group.layer) {
                  let filter = cache_group
                    .layer
                    .native()
                    .expect("eligible groups should have native layer filters");
                  if !filter(module.get_layer().map(|layer| layer.as_str())) {
                    continue;
                  }
                }
                let name = name_for_condition
                  .get_or_insert_with(|| module.name_for_condition())
                  .as_deref();
                let is_match = match &cache_group.test {
                  CacheGroupTest::String(test) => name.is_some_and(|name| name.starts_with(test)),
                  CacheGroupTest::RegExp(test) => name.is_some_and(|name| test.test(name)),
                  _ => unreachable!("only native module conditions should be precomputed"),
                };
                if is_match {
                  modules.insert(module_index);
                }
              }
            }
          }
        }
        matches
      })
      .collect::<Vec<_>>();
    let mut matches = allocate_matches(all_modules.len());
    for (chunk_index, chunk_matches) in matched_chunks.into_iter().enumerate() {
      let offset = chunk_index * modules_per_job;
      for (matched, chunk) in matches.iter_mut().zip(chunk_matches) {
        if let (Some(matched), Some(chunk)) = (matched, chunk) {
          for (modules, chunk_modules) in matched.iter_mut().zip(chunk) {
            for index in chunk_modules.ones() {
              modules.insert(offset + index);
            }
          }
        }
      }
    }
    for stage in &mut matches {
      if stage.as_ref().is_some_and(|groups| {
        groups
          .iter()
          .any(|modules| modules.count_ones(..) == all_modules.len())
      }) {
        *stage = None;
      }
    }
    matches
  }

  #[allow(clippy::too_many_arguments)]
  #[instrument(name = "Compilation:SplitChunks:prepare_module_group_map",target=TRACING_BENCH_TARGET, skip_all)]
  pub(crate) async fn prepare_module_group_map(
    &self,
    combinator: &Combinator,
    all_modules: &[ModuleIdentifier],
    cache_groups: Vec<IndexedCacheGroup<'_>>,
    native_matches: Option<Vec<FixedBitSet>>,
    compilation: &Compilation,
    module_chunks: &[SsoHashSet<ChunkUkey>],
    chunk_index_map: &FxHashMap<ChunkUkey, u32>,
    module_sizes: &ModuleSizes,
  ) -> Result<ModuleGroupMap> {
    // Pretested anonymous groups with unchanged chunk sets can build one
    // candidate at a time in parallel, without a shared entry per module.
    if let Some(matches) = &native_matches
      && Self::can_prepare_native_cache_groups(&cache_groups)
      && cache_groups.iter().all(|indexed| {
        let group = indexed.cache_group;
        !group.used_exports
          && matches!(group.chunk_filter, ChunkFilter::All)
          && matches!(group.name, ChunkNameGetter::Disabled)
          && (self.dedup_depth == 0 || !indexed.uses_intersections())
      })
    {
      debug_assert_eq!(matches.len(), cache_groups.len());
      let mut groups = Vec::new();
      let mut row_slots = Vec::new();
      for (indexed, matches) in cache_groups.iter().zip(matches) {
        groups.extend(combinator.prepare_original_groups(
          indexed,
          matches,
          all_modules,
          module_chunks,
          &mut row_slots,
        ));
      }
      return Ok(order_module_groups(groups));
    }

    let module_graph = compilation.get_module_graph();
    let module_group_map: FxDashMap<ModuleGroupKey, ModuleGroup> = FxDashMap::default();
    // Only function filters use this preparation-scoped memo. Native-only
    // preparation does not allocate a table or change its Rayon fast path.
    let selected_chunks_cache = cache_groups
      .iter()
      .any(|indexed| indexed.cache_group.chunk_filter.is_func())
      .then(SelectedChunksCache::default);
    let name_batch_getters = self.name_batch_getters.as_deref();
    // Module callbacks still run once in the existing asynchronous pass.
    // Anonymous all-chunk candidates can then be assembled independently,
    // avoiding a shared-map lookup for every candidate/module association.
    let direct_matches: Vec<_> = cache_groups
      .iter()
      .map(|indexed| {
        let group = indexed.cache_group;
        (combinator.candidates(group.used_exports).is_some()
          && indexed.uses_intersections()
          && matches!(group.chunk_filter, ChunkFilter::All))
        .then(|| {
          (0..all_modules.len())
            .map(|_| AtomicBool::new(false))
            .collect::<Vec<_>>()
        })
      })
      .collect();
    let has_name_batch_callback = cache_groups.iter().any(|group| group.has_name_batch_getter);
    let (name_sender, name_receiver) = if has_name_batch_callback {
      let (sender, receiver) = mpsc::unbounded();
      (Some(sender), Some(receiver))
    } else {
      (None, None)
    };

    // These filters cannot yield or invoke user callbacks. Run their CPU work
    // on Rayon instead of allocating and joining one Tokio task per module.
    let use_native_preparation = Self::can_prepare_native_cache_groups(&cache_groups);
    let process_module = async |module_index: usize,
                                module_identifier: ModuleIdentifier,
                                name_sender: Option<mpsc::UnboundedSender<PendingNameRequest>>|
           -> Result<()> {
      let belong_to_chunks = module_chunks
        .get(module_index)
        .expect("should have module chunks");
      if belong_to_chunks.is_empty() {
        return Ok(());
      }

      let module = module_graph
        .module_by_identifier(&module_identifier)
        .expect("should have module")
        .as_ref();
      let mut named_usage = None;
      let mut used_exports_combinations = [None, None];
      let mut non_used_exports_combinations = [None, None];

      for (cache_group_position, indexed_cache_group) in cache_groups.iter().enumerate() {
        let cache_group = indexed_cache_group.cache_group;
        let has_name_batch_getter = indexed_cache_group.has_name_batch_getter;
        let is_match = if let Some(matches) = &native_matches {
          matches[cache_group_position].contains(module_index)
        } else {
          if !is_default_module_type_filter(&cache_group.r#type) && !(cache_group.r#type)(module) {
            continue;
          }
          if !is_default_module_layer_filter(&cache_group.layer) {
            let matched = if let Some(filter) = cache_group.layer.native() {
              filter(module.get_layer().map(|layer| layer.as_str()))
            } else {
              cache_group
                .layer
                .call(module.get_layer().map(ToString::to_string))
                .await?
            };
            if !matched {
              continue;
            }
          }
          match &cache_group.test {
            CacheGroupTest::String(test) => module
              .name_for_condition()
              .is_some_and(|name| name.starts_with(test)),
            CacheGroupTest::RegExp(test) => module
              .name_for_condition()
              .is_some_and(|name| test.test(&name)),
            CacheGroupTest::Fn(test) => test(CacheGroupTestFnCtx {
              compilation,
              module,
            })
            .await?
            .unwrap_or_default(),
            CacheGroupTest::Enabled => true,
          }
        };
        if !is_match || belong_to_chunks.len() < cache_group.min_chunks as usize {
          continue;
        }
        if let Some(matches) = &direct_matches[cache_group_position] {
          matches[module_index].store(true, Ordering::Relaxed);
        }

        // For a fixed name, every filtered subset is contained in the filtered
        // original. It cannot qualify alone or contribute any additional chunks.
        if let Some(name) = indexed_cache_group.direct_name() {
          let add = |chunks| {
            add_named_partition(
              &module_group_map,
              indexed_cache_group,
              name,
              module_identifier,
              chunks,
              compilation,
            );
          };
          if !cache_group.used_exports || combinator.single_runtime || belong_to_chunks.len() == 1 {
            add(Either::Left(belong_to_chunks.iter()));
          } else if let Some(keys) = combinator.grouped_by_exports.get(module_index) {
            // Reuse the partitions prepared before any callbacks ran.
            for key in keys {
              let original = combinator.used_exports_combinations[key].original();
              add(Either::Right(original.iter()));
            }
          } else {
            let usage = if let Some(snapshot) = combinator.named_usage_snapshot.get(module_index) {
              snapshot
            } else {
              // Native groups share these partitions even if their minChunks differ.
              debug_assert!(use_native_preparation);
              named_usage.get_or_insert_with(|| {
                Combinator::named_usage(
                  &module_identifier,
                  belong_to_chunks,
                  &compilation.exports_info_artifact,
                  &compilation.build_chunk_graph_artifact.chunk_by_ukey,
                  1,
                )
              })
            };
            match usage {
              NamedUsage::Original => add(Either::Left(belong_to_chunks.iter())),
              NamedUsage::Partitions(partitions) => {
                for chunks in partitions {
                  add(Either::Right(chunks.iter()));
                }
              }
            }
          }
          continue;
        }

        let include_intersections =
          self.dedup_depth > 0 && indexed_cache_group.uses_intersections();
        let combinations = if cache_group.used_exports {
          let combinations = &mut used_exports_combinations[include_intersections as usize];
          if combinations.is_none() {
            *combinations =
              Some(combinator.get_combinations(module_index, true, include_intersections));
          }
          combinations
            .as_ref()
            .expect("should have used exports combinations")
        } else {
          let combinations = &mut non_used_exports_combinations[include_intersections as usize];
          if combinations.is_none() {
            *combinations =
              Some(combinator.get_combinations(module_index, false, include_intersections));
          }
          combinations
            .as_ref()
            .expect("should have non-used exports combinations")
        };

        for chunk_combination in combinations.iter() {
          if chunk_combination.is_empty()
            || chunk_combination.len() < cache_group.min_chunks as usize
          {
            continue;
          }

          if matches!(&cache_group.chunk_filter, ChunkFilter::All)
            && matches!(&cache_group.name, ChunkNameGetter::Disabled)
            && !has_name_batch_getter
          {
            let mut module_group = module_group_map
              .entry(ModuleGroupKey::Anonymous {
                cache_group_index: indexed_cache_group.cache_group_index,
                chunks_key: chunk_combination.key,
              })
              .or_insert_with(|| {
                ModuleGroup::new(None, indexed_cache_group.cache_group_index, cache_group)
              });
            module_group.add_module_with_shared_chunks(
              module.identifier(),
              chunk_combination.iter().copied(),
            );
            continue;
          }

          let selected_chunks = match &cache_group.chunk_filter {
            ChunkFilter::All => SelectedChunks::All(chunk_combination),
            ChunkFilter::Func(_) => {
              let selected = {
                let mut entries = selected_chunks_cache
                  .as_ref()
                  .expect("function filters should have a selected chunks cache")
                  .entry((indexed_cache_group.cache_group_index, chunk_combination.key))
                  .or_default();
                // ChunksKey is a hash, not exact set identity. Compare membership
                // on every hit, including combinations from used-export grouping.
                if let Some(entry) = entries.iter().find(|entry| {
                  Arc::ptr_eq(&entry.combination, &chunk_combination.data)
                    || entry.combination.chunks == chunk_combination.data.chunks
                }) {
                  Arc::clone(&entry.selected)
                } else {
                  let selected = Arc::new(OnceCell::new());
                  entries.push(SelectedChunksCacheEntry {
                    combination: Arc::clone(&chunk_combination.data),
                    selected: Arc::clone(&selected),
                  });
                  selected
                }
              };
              // Drop the map guard before awaiting the single-flight initializer.
              // Failed/cancelled initializations leave the cell empty for retries.
              let selected = selected
                .get_or_try_init(|| async {
                  let chunks = join_all(chunk_combination.iter().map(|chunk| async move {
                    cache_group
                      .chunk_filter
                      .test_func(chunk, compilation)
                      .await
                      .map(|matched| (chunk, matched))
                  }))
                  .await
                  .into_iter()
                  .collect::<Result<Vec<_>>>()?
                  .into_iter()
                  .filter_map(|(chunk, matched)| matched.then_some(*chunk))
                  .collect::<FxHashSet<_>>();
                  Ok::<_, rspack_error::Error>(chunks)
                })
                .await?;
              // Equal memberships can have different hash-set layouts. Keep
              // only filter results in the cell, never the initializer's order.
              // Every module follows its own combination, exactly as uncached
              // filtering does, including the original Filtered/key() path.
              SelectedChunks::Filtered(
                chunk_combination
                  .iter()
                  .filter(|chunk| selected.contains(chunk))
                  .copied()
                  .collect(),
              )
            }
            _ => SelectedChunks::Filtered(
              chunk_combination
                .iter()
                .filter(|chunk| cache_group.chunk_filter.test_internal(chunk, compilation))
                .copied()
                .collect(),
            ),
          };

          if selected_chunks.len() < cache_group.min_chunks as usize {
            continue;
          }

          let chunk_name = if has_name_batch_getter {
            let name_sender = name_sender
              .as_ref()
              .expect("name callback should have a batch coordinator");
            let (response, response_receiver) = oneshot::channel();
            if name_sender
              .unbounded_send(PendingNameRequest {
                module: module.identifier(),
                chunks: selected_chunks.iter().copied().collect(),
                cache_group_position,
                response: Some(response),
              })
              .is_err()
            {
              return Ok(());
            }
            let Ok(chunk_name) = response_receiver.await else {
              return Ok(());
            };
            chunk_name
          } else {
            match &cache_group.name {
              ChunkNameGetter::String(name) => Some(name.clone()),
              ChunkNameGetter::Disabled => None,
              ChunkNameGetter::Fn(get_name) => {
                let chunks = selected_chunks.iter().copied().collect::<Vec<_>>();
                get_name(ChunkNameGetterFnCtx {
                  module,
                  compilation,
                  chunks: &chunks,
                  cache_group_key: &cache_group.key,
                })
                .await?
              }
            }
          };

          merge_matched_item_into_module_group_map(
            MatchedItem {
              module,
              cache_group,
              cache_group_index: indexed_cache_group.cache_group_index,
              selected_chunks,
            },
            chunk_name,
            &module_group_map,
            chunk_index_map,
          );
        }
      }
      Ok(())
    };

    if let Some(matches) = &native_matches {
      let mut candidates = FixedBitSet::with_capacity(all_modules.len());
      for modules in matches {
        candidates.union_with(modules);
      }
      candidates
        .ones()
        .collect::<Vec<_>>()
        .par_iter()
        .try_for_each(|&module_index| {
          process_module(module_index, all_modules[module_index], None)
            .now_or_never()
            .expect("native cache-group preparation should not yield")
        })?;
    } else if use_native_preparation {
      all_modules
        .par_iter()
        .enumerate()
        .try_for_each(|(module_index, module_identifier)| {
          process_module(module_index, *module_identifier, None)
            .now_or_never()
            .expect("native cache-group preparation should not yield")
        })?;
    } else {
      let module_group_results = rspack_parallel::scope::<_, Result<_>>(|token| {
        if let Some(name_receiver) = name_receiver {
          let coordinator = unsafe {
            token.used((
              name_receiver,
              &cache_groups,
              name_batch_getters.expect("should have batch name getters"),
              compilation,
            ))
          };
          coordinator.spawn(
            |(name_receiver, cache_groups, name_batch_getters, compilation)| async move {
              process_name_requests(name_receiver, cache_groups, name_batch_getters, compilation)
                .await
            },
          );
        }
        all_modules
          .iter()
          .enumerate()
          .for_each(|(module_index, module_identifier)| {
            let name_sender = name_sender.clone();
            let s = unsafe {
              token.used((
                &process_module,
                module_index,
                *module_identifier,
                name_sender,
              ))
            };
            s.spawn(
              |(process_module, module_index, module_identifier, name_sender)| async move {
                process_module(module_index, module_identifier, name_sender).await
              },
            );
          });
        drop(name_sender);
      })
      .await
      .into_iter()
      .map(|result| result.to_rspack_result())
      .collect::<Result<Vec<_>>>()?;
      for result in module_group_results {
        result?;
      }
    }

    let module_group_count = module_group_map.len();
    let mut result = Vec::with_capacity(module_group_count);
    result.extend(module_group_map);
    if direct_matches.iter().any(Option::is_some) {
      let chunks_by_index = chunks_by_index(chunk_index_map);
      for (indexed, matches) in cache_groups.iter().zip(&direct_matches) {
        if let Some(matches) = matches {
          result.extend(combinator.prepare_direct_groups(
            indexed,
            matches,
            all_modules,
            &chunks_by_index,
            module_sizes,
          ));
        }
      }
    }
    Ok(order_module_groups(result))
  }

  // #[tracing::instrument(skip_all)]
  pub(super) fn remove_all_modules_from_other_module_groups(
    &self,
    placed_module_chunks: &ModuleChunkMap,
    module_group_map: &mut ModuleGroupMap,
    module_sizes: &ModuleSizes,
    placed_exact_size: Option<ExactSharedSize>,
    ranking: &mut GroupRanking,
  ) {
    if module_group_map.is_empty() {
      return;
    }
    let placed_chunk_mask = placed_module_chunks.chunk_mask();
    let candidates = module_group_map
      .values()
      .enumerate()
      .filter_map(|(index, module_group)| {
        module_group
          .may_have_chunks_in_mask(placed_chunk_mask)
          .then_some(index)
      })
      .take(PARALLEL_MODULE_GROUP_THRESHOLD)
      .collect::<Vec<_>>();
    let update_limit = module_group_map.len() / 4;
    let keys_of_invalid_group = if candidates.len() < PARALLEL_MODULE_GROUP_THRESHOLD {
      let mut duplicated_modules = Vec::new();
      let mut invalid = Vec::new();
      let mut updated = 0;
      for index in candidates {
        let (key, group) = module_group_map
          .get_index_mut(index)
          .expect("candidate index should be valid");
        match self.update_after_placement(
          key,
          group,
          placed_module_chunks,
          module_sizes,
          placed_exact_size,
          &mut duplicated_modules,
        ) {
          CandidateUpdate::Discard => invalid.push(key.clone()),
          CandidateUpdate::Updated if matches!(ranking, GroupRanking::Tournament(_)) => {
            updated += 1;
            if updated > update_limit {
              ranking.use_scan();
            } else {
              ranking.changed(index);
            }
          }
          _ => {}
        }
      }
      invalid
    } else {
      // Chunk mask hits can far outnumber actual changes. Collect surviving
      // updates by slot and invalidate them before swap removals move groups.
      let tracking = matches!(ranking, GroupRanking::Tournament(_));
      let (invalid, updated): (Vec<_>, Vec<_>) = module_group_map
        .par_iter_mut()
        .enumerate()
        .map_init(Vec::new, |duplicated_modules, (index, (key, group))| {
          if !group.may_have_chunks_in_mask(placed_chunk_mask) {
            return None;
          }
          match self.update_after_placement(
            key,
            group,
            placed_module_chunks,
            module_sizes,
            placed_exact_size,
            duplicated_modules,
          ) {
            CandidateUpdate::Discard => Some(Either::Left(key.clone())),
            CandidateUpdate::Updated if tracking => Some(Either::Right(index)),
            _ => None,
          }
        })
        .filter_map(std::convert::identity)
        .partition_map(std::convert::identity);
      if updated.len() > update_limit {
        ranking.use_scan();
      } else {
        for index in updated {
          ranking.changed(index);
        }
      }
      invalid
    };

    let mut removed = Vec::with_capacity(keys_of_invalid_group.len());
    for key in keys_of_invalid_group {
      if let Some((slot, _, group)) = module_group_map.swap_remove_full(&key) {
        ranking.removed(slot, module_group_map.len());
        removed.push(group);
      }
    }
    if removed.len() >= PARALLEL_MODULE_GROUP_THRESHOLD {
      removed.into_par_iter().for_each(drop);
    }
  }

  fn update_after_placement(
    &self,
    key: &ModuleGroupKey,
    other_module_group: &mut ModuleGroup,
    placed_module_chunks: &ModuleChunkMap,
    module_sizes: &ModuleSizes,
    placed_exact_size: Option<ExactSharedSize>,
    duplicated_modules: &mut Vec<ModuleIdentifier>,
  ) -> CandidateUpdate {
    duplicated_modules.clear();
    let cache_group = other_module_group.get_cache_group(&self.cache_groups);
    match other_module_group.update_candidate(
      placed_module_chunks,
      cache_group,
      module_sizes,
      placed_exact_size,
      duplicated_modules,
    ) {
      CandidateUpdate::Updated => {}
      other => return other,
    }

    if other_module_group.modules.is_empty() {
      tracing::trace!("{key} is deleted for having empty modules");
      return CandidateUpdate::Discard;
    }

    tracing::trace!("other_module_group: {other_module_group:#?}");
    tracing::trace!("placed_module_chunks: {placed_module_chunks:#?}");

    // Since we removed some modules and chunks from the `other_module_group`. There are chances
    // that the `min_chunks` and `min_size` validation is not satisfied anymore.

    // Validate `min_size` again
    if remove_min_size_violating_modules(key, other_module_group, cache_group, module_sizes) {
      tracing::trace!(
        "{key} is deleted for violating min_size {:#?}",
        cache_group.min_size,
      );
      return CandidateUpdate::Discard;
    }

    other_module_group.rebuild_chunks();

    // Validate `min_chunks` again
    if other_module_group.chunks.len() < cache_group.min_chunks as usize {
      tracing::trace!(
        "{key} is deleted for each_module_group.chunks.len()({:?}) < cache_group.min_chunks({:?})",
        other_module_group.chunks.len(),
        cache_group.min_chunks
      );
      return CandidateUpdate::Discard;
    }

    let chunks_len = other_module_group.chunks.len();
    if !Self::check_min_size_reduction(
      other_module_group.get_sizes(module_sizes),
      &cache_group.min_size_reduction,
      chunks_len,
    ) {
      // Deleting one source type can temporarily leave another below
      // minSizeReduction. Further native placements may remove that type;
      // keep the remaining candidate in place when another type still fits.
      if other_module_group.can_recover(cache_group, module_sizes, chunks_len) {
        other_module_group.set_selectable(false);
        other_module_group.mark_placement_changed();
        return CandidateUpdate::Updated;
      }
      tracing::trace!(
        "{key} is deleted for violating min_size {:#?}",
        cache_group.min_size,
      );
      return CandidateUpdate::Discard;
    }

    other_module_group.set_selectable(true);
    CandidateUpdate::Updated
  }
}

fn add_named_partition<'a>(
  module_group_map: &FxDashMap<ModuleGroupKey, ModuleGroup>,
  indexed: &IndexedCacheGroup<'_>,
  name: &str,
  module: ModuleIdentifier,
  chunks: impl ExactSizeIterator<Item = &'a ChunkUkey>,
  compilation: &Compilation,
) {
  let cache_group = indexed.cache_group;
  let min_chunks = cache_group.min_chunks as usize;
  if chunks.len() < min_chunks {
    return;
  }
  let selected = if matches!(cache_group.chunk_filter, ChunkFilter::All) {
    Either::Left(chunks.copied())
  } else {
    let filtered = chunks
      .filter(|chunk| cache_group.chunk_filter.test_internal(chunk, compilation))
      .copied()
      .collect::<Vec<_>>();
    if filtered.len() < min_chunks {
      return;
    }
    Either::Right(filtered.into_iter())
  };
  let cache_group_index = indexed.cache_group_index;
  module_group_map
    .entry(ModuleGroupKey::Named {
      cache_group_index,
      chunk_name: name.to_owned(),
    })
    .or_insert_with(|| ModuleGroup::new(Some(name.to_owned()), cache_group_index, cache_group))
    .add_module(module, selected);
}

fn merge_matched_item_into_module_group_map(
  matched_item: MatchedItem<'_>,
  chunk_name: Option<String>,
  module_group_map: &FxDashMap<ModuleGroupKey, ModuleGroup>,
  chunk_index_map: &FxHashMap<ChunkUkey, u32>,
) {
  let MatchedItem {
    module,
    cache_group_index,
    cache_group,
    selected_chunks,
  } = matched_item;

  // `Module`s with the same chunk_name would be merged together.
  // `Module`s could be in different `ModuleGroup`s.
  let is_named = chunk_name.is_some();
  let key = if let Some(cache_group_name) = &chunk_name {
    ModuleGroupKey::Named {
      cache_group_index,
      chunk_name: cache_group_name.clone(),
    }
  } else {
    ModuleGroupKey::Anonymous {
      cache_group_index,
      chunks_key: selected_chunks
        .key()
        .unwrap_or_else(|| get_key(selected_chunks.iter().copied(), chunk_index_map)),
    }
  };

  let mut module_group = {
    module_group_map
      .entry(key)
      .or_insert_with(|| ModuleGroup::new(chunk_name, cache_group_index, cache_group))
  };
  merge_matched_item_into_module_group(module, selected_chunks, is_named, &mut module_group);
}

fn merge_matched_item_into_module_group(
  module: &dyn Module,
  selected_chunks: SelectedChunks<'_>,
  is_named: bool,
  module_group: &mut ModuleGroup,
) {
  if is_named {
    module_group.add_module(module.identifier(), selected_chunks.iter().copied());
  } else {
    module_group
      .add_module_with_shared_chunks(module.identifier(), selected_chunks.iter().copied());
  }
}
