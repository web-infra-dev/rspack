use std::{
  cmp::Ordering,
  fmt,
  sync::{Arc, LazyLock, OnceLock},
};

use derive_more::Debug;
use rspack_collections::{IdentifierDashMap, IdentifierMap, IdentifierSet};
use rspack_core::{ChunkUkey, Context, ModuleIdentifier, SourceType};
use rspack_util::identifier::make_paths_relative;
use rustc_hash::FxHashSet;
use smallvec::SmallVec;

use crate::{
  CacheGroup,
  common::{ModuleChunkMap, ModuleSizes, SplitChunkSizes, chunk_mask},
};

pub(crate) struct IndexedCacheGroup<'a> {
  pub cache_group_index: u32,
  pub cache_group: &'a CacheGroup,
}

impl<'a> IndexedCacheGroup<'a> {
  pub fn compare_by_priority(&self, other: &Self) -> Ordering {
    self
      .cache_group
      .priority
      .partial_cmp(&other.cache_group.priority)
      .unwrap_or(Ordering::Equal)
  }

  pub fn compare_by_index(&self, other: &Self) -> Ordering {
    self.cache_group_index.cmp(&other.cache_group_index)
  }
}

pub(super) struct LocalModuleRanks {
  by_index: Vec<u32>,
  by_rank: Vec<ModuleIdentifier>,
}

pub(crate) struct RelativeModuleKeys<'a> {
  context: Context,
  modules: &'a [ModuleIdentifier],
  indices: &'a IdentifierMap<usize>,
  local_ranks: OnceLock<Option<LocalModuleRanks>>,
  keys: LazyLock<IdentifierDashMap<Arc<str>>>,
}

impl<'a> RelativeModuleKeys<'a> {
  pub(crate) fn new(
    context: Context,
    modules: &'a [ModuleIdentifier],
    indices: &'a IdentifierMap<usize>,
  ) -> Self {
    Self {
      context,
      modules,
      indices,
      local_ranks: OnceLock::new(),
      keys: LazyLock::new(IdentifierDashMap::default),
    }
  }

  pub(super) fn local_ranks(&self) -> Option<&LocalModuleRanks> {
    self
      .local_ranks
      .get_or_init(|| self.build_local_ranks())
      .as_ref()
  }

  fn build_local_ranks(&self) -> Option<LocalModuleRanks> {
    u32::try_from(self.modules.len()).ok()?;
    let context = self.context.as_str();
    let path = std::path::Path::new(context);
    if !path.is_absolute()
      || context.contains(['!', '|', '?'])
      || path
        .components()
        .any(|component| component == std::path::Component::ParentDir)
    {
      return None;
    }
    #[cfg(windows)]
    if !matches!(path.components().next(), Some(std::path::Component::Prefix(prefix)) if matches!(prefix.kind(), std::path::Prefix::Disk(_)))
    {
      return None;
    }

    let root = context.trim_end_matches(std::path::is_separator);
    let mut names = Vec::with_capacity(self.modules.len());
    for (index, module) in self.modules.iter().enumerate() {
      let Some(suffix) = module
        .as_str()
        .strip_prefix(root)
        .and_then(|path| path.strip_prefix(std::path::is_separator))
      else {
        continue;
      };
      #[cfg(windows)]
      let suffix = suffix.replace('\\', "/");
      if suffix
        .split('/')
        .any(|part| matches!(part, "" | "." | ".."))
        || suffix
          .as_bytes()
          .iter()
          .any(|b| matches!(b, b'!' | b'|' | b'?' | b':'))
      {
        continue;
      }
      names.push((suffix, index));
    }
    if names.is_empty() {
      return None;
    }
    names.sort_unstable_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let mut by_index = vec![u32::MAX; self.modules.len()];
    let mut by_rank = Vec::with_capacity(names.len());
    for (rank, equal) in (0u32..).zip(names.chunk_by(|a, b| a.0 == b.0)) {
      by_rank.push(self.modules[equal[0].1]);
      for (_, index) in equal {
        by_index[*index] = rank;
      }
    }
    Some(LocalModuleRanks { by_index, by_rank })
  }

  fn get(&self, module: ModuleIdentifier) -> Arc<str> {
    if let Some(key) = self.keys.get(&module) {
      return Arc::clone(key.value());
    }
    Arc::clone(
      self
        .keys
        .entry(module)
        .or_insert_with(|| make_paths_relative(self.context.as_str(), module.as_str()).into())
        .value(),
    )
  }
}

#[derive(Debug)]
enum SortedModules {
  Ranks(Vec<u32>),
  Names(Vec<Arc<str>>),
}

impl SortedModules {
  fn compare(&self, other: &Self, keys: &RelativeModuleKeys<'_>) -> Ordering {
    let compare_names = |ranks: &[u32], names: &[Arc<str>]| {
      let table = keys
        .local_ranks()
        .expect("ranks have already been assigned");
      ranks
        .iter()
        .map(|&rank| keys.get(table.by_rank[rank as usize]))
        .cmp(names.iter().cloned())
    };
    match (self, other) {
      (Self::Ranks(a), Self::Ranks(b)) => a.cmp(b),
      (Self::Names(a), Self::Names(b)) => a.cmp(b),
      (Self::Ranks(a), Self::Names(b)) => compare_names(a, b),
      (Self::Names(a), Self::Ranks(b)) => compare_names(b, a).reverse(),
    }
  }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum ModuleGroupKey {
  Named {
    cache_group_index: u32,
    chunk_name: String,
  },
  Anonymous {
    cache_group_index: u32,
    chunks_key: u64,
  },
}

impl fmt::Display for ModuleGroupKey {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      Self::Named {
        cache_group_index,
        chunk_name,
      } => write!(
        f,
        "named(cache_group_index={cache_group_index}, chunk_name={chunk_name})"
      ),
      Self::Anonymous {
        cache_group_index,
        chunks_key,
      } => write!(
        f,
        "anonymous(cache_group_index={cache_group_index}, chunks_key={chunks_key:x})"
      ),
    }
  }
}

/// `ModuleGroup` is a abstraction of middle step for splitting chunks.
///
/// `ModuleGroup` captures/contains a bunch of modules due to the `optimization.splitChunks` configuration.
///
/// `ModuleGroup` would be transform into `Chunk`s in the end.
///
///  A `ModuleGroup` would be transform into multiple `Chunk`s if the `name` dynamic computed
///
/// The original name of `ModuleGroup` is `ChunkInfoItem` borrowed from Webpack
#[derive(Debug)]
enum ModuleGroupChunks {
  /// Anonymous groups are keyed by their exact chunk combination. `None` means the selected chunks
  /// are still identical to `ModuleGroup::chunks`; a snapshot is created only if that union is
  /// later mutated while choosing a reused destination.
  Shared(Option<FxHashSet<ChunkUkey>>),
  /// A named group can merge modules selected from different chunk combinations.
  ByModule(IdentifierMap<FxHashSet<ChunkUkey>>),
}

pub(crate) enum CandidateUpdate {
  Unchanged,
  Updated,
  Discard,
}

#[derive(Debug)]
pub(crate) struct ModuleGroup {
  pub modules: IdentifierSet,
  /// Packed `selectable` / `placement_changed` / stale size reduction flags. A
  /// single byte keeps `ModuleGroup` within the padding next to the other small
  /// fields, so the struct (moved by sorts and `swap_remove`) does not grow.
  candidate_flags: u8,
  /// The chunks selected for each module. Anonymous groups structurally share their exact chunk
  /// combination instead of allocating one set per module.
  #[debug(skip)]
  module_chunks: ModuleGroupChunks,
  /// the real index used for mapping the ModuleGroup to corresponding CacheGroup
  pub cache_group_index: u32,
  pub cache_group_reuse_existing_chunk: bool,
  /// If the `ModuleGroup` is going to create a chunk, which will be named using `chunk_name`
  /// A module
  pub chunk_name: Option<String>,

  /// `Chunk`s which `Module`s in this ModuleGroup belong to
  #[debug(skip)]
  pub chunks: FxHashSet<ChunkUkey>,
  /// A conservative snapshot of the group's chunks before selection starts. Later operations only
  /// remove chunks, so retaining the original bits can add false positives but never false
  /// negatives to cleanup filtering.
  chunk_mask: u64,
  modules_for_compare: Option<SortedModules>,
  accounted_removals: usize,
  has_modules_without_source_types: bool,
  removed: Vec<ModuleIdentifier>,
  sizes: SplitChunkSizes,
  size_reduction: f64,
}

// Most consecutive module sizes have the same source type. Keep that running
// total in a local value instead of hashing the type for every module. Flush on
// type changes so insertion order and each floating-point operation stay intact.
struct SizeAccumulator<'a> {
  sizes: &'a mut SplitChunkSizes,
  cached: Option<(SourceType, f64)>,
}

impl SizeAccumulator<'_> {
  fn get(&mut self, ty: SourceType) -> &mut f64 {
    if self
      .cached
      .as_ref()
      .is_some_and(|(cached, _)| *cached != ty)
    {
      let (ty, size) = self.cached.take().expect("cached source type");
      self.sizes.insert(ty, size);
    }
    &mut self
      .cached
      .get_or_insert_with(|| (ty, *self.sizes.entry(ty).or_default()))
      .1
  }

  fn finish(self) {
    if let Some((ty, size)) = self.cached {
      self.sizes.insert(ty, size);
    }
  }
}

impl ModuleGroup {
  const SELECTABLE: u8 = 1 << 0;
  const PLACEMENT_CHANGED: u8 = 1 << 1;
  const SIZE_REDUCTION_STALE: u8 = 1 << 2;

  /// Only threshold-invalid candidates are skipped by selection. Cleanup can
  /// make them selectable again within this priority's existing queue.
  #[inline]
  pub fn selectable(&self) -> bool {
    self.candidate_flags & Self::SELECTABLE != 0
  }

  #[inline]
  pub fn set_selectable(&mut self, selectable: bool) {
    if selectable {
      self.candidate_flags |= Self::SELECTABLE;
    } else {
      self.candidate_flags &= !Self::SELECTABLE;
    }
  }

  #[inline]
  pub fn placement_changed(&self) -> bool {
    self.candidate_flags & Self::PLACEMENT_CHANGED != 0
  }

  #[inline]
  pub fn mark_placement_changed(&mut self) {
    self.candidate_flags |= Self::PLACEMENT_CHANGED;
  }

  #[inline]
  fn mark_size_reduction_stale(&mut self) {
    self.candidate_flags |= Self::SIZE_REDUCTION_STALE;
  }

  pub fn new(chunk_name: Option<String>, cache_group_index: u32, cache_group: &CacheGroup) -> Self {
    let module_chunks = if chunk_name.is_some() {
      ModuleGroupChunks::ByModule(Default::default())
    } else {
      ModuleGroupChunks::Shared(None)
    };
    Self {
      modules: Default::default(),
      candidate_flags: Self::SELECTABLE,
      module_chunks,
      cache_group_index,
      cache_group_reuse_existing_chunk: cache_group.reuse_existing_chunk,
      sizes: Default::default(),
      chunks: Default::default(),
      chunk_mask: 0,
      modules_for_compare: None,
      chunk_name,
      accounted_removals: 0,
      has_modules_without_source_types: false,
      removed: Default::default(),
      size_reduction: 0.0,
    }
  }

  pub fn get_source_types_modules(
    &self,
    ty: &[SourceType],
    module_sizes: &ModuleSizes,
  ) -> IdentifierSet {
    // Most candidates never violate a source-type threshold. Materialize this
    // filtered membership only when needed instead of duplicating every
    // candidate's module set while calculating its size.
    self
      .modules
      .iter()
      .filter_map(|module| {
        let sizes = module_sizes.get(module).expect("should have module size");
        if ty.iter().any(|ty| sizes.contains_key(ty)) {
          Some(*module)
        } else {
          None
        }
      })
      .collect()
  }

  pub fn has_only_source_types(&self, source_types: &[SourceType]) -> bool {
    // Size keys are never removed. They conservatively cover every remaining
    // module, including after partial removals, without rescanning the modules.
    !self.has_modules_without_source_types && self.sizes.keys().all(|ty| source_types.contains(ty))
  }

  pub fn add_module(
    &mut self,
    module: ModuleIdentifier,
    chunks: impl IntoIterator<Item = ChunkUkey>,
  ) {
    self.modules.insert(module);
    let ModuleGroupChunks::ByModule(module_chunks) = &mut self.module_chunks else {
      unreachable!("add_module should only be used for named module groups");
    };
    let module_chunks = module_chunks.entry(module).or_default();
    for chunk in chunks {
      module_chunks.insert(chunk);
      self.chunks.insert(chunk);
    }
    self.mark_size_reduction_stale();
  }

  pub fn add_module_with_shared_chunks(
    &mut self,
    module: ModuleIdentifier,
    chunks: impl IntoIterator<Item = ChunkUkey>,
  ) {
    self.modules.insert(module);
    let ModuleGroupChunks::Shared(shared_chunks) = &mut self.module_chunks else {
      unreachable!("shared chunks should only be used for anonymous module groups");
    };
    if self.chunks.is_empty() {
      debug_assert!(shared_chunks.is_none());
      self.chunks.extend(chunks);
    }
  }

  pub fn remove_group_chunk(&mut self, chunk: &ChunkUkey) {
    if let ModuleGroupChunks::Shared(shared_chunks) = &mut self.module_chunks
      && shared_chunks.is_none()
    {
      *shared_chunks = Some(self.chunks.clone());
    }
    self.chunks.remove(chunk);
  }

  pub fn get_module_chunks(&self, module: &ModuleIdentifier) -> Option<&FxHashSet<ChunkUkey>> {
    if !self.modules.contains(module) {
      return None;
    }
    match &self.module_chunks {
      ModuleGroupChunks::Shared(Some(chunks)) => Some(chunks),
      ModuleGroupChunks::Shared(None) => Some(&self.chunks),
      ModuleGroupChunks::ByModule(module_chunks) => module_chunks.get(module),
    }
  }

  pub fn uses_shared_module_chunks(&self) -> bool {
    matches!(self.module_chunks, ModuleGroupChunks::Shared(_))
  }

  pub fn shared_module_chunks(&self) -> Option<&FxHashSet<ChunkUkey>> {
    match &self.module_chunks {
      ModuleGroupChunks::Shared(Some(chunks)) => Some(chunks),
      ModuleGroupChunks::Shared(None) => Some(&self.chunks),
      ModuleGroupChunks::ByModule(_) => None,
    }
  }

  pub fn remove_module(&mut self, module: ModuleIdentifier) {
    self.remove_modules([module]);
  }

  pub fn remove_modules(&mut self, modules: impl IntoIterator<Item = ModuleIdentifier>) {
    match &mut self.module_chunks {
      ModuleGroupChunks::Shared(_) => {
        for module in modules {
          if self.modules.remove(&module) {
            self.removed.push(module);
          }
        }
      }
      ModuleGroupChunks::ByModule(module_chunks) => {
        for module in modules {
          if self.modules.remove(&module) {
            module_chunks.remove(&module);
            self.removed.push(module);
            self.candidate_flags |= Self::SIZE_REDUCTION_STALE;
          }
        }
      }
    }
  }

  pub fn remove_shared_modules(&mut self, modules: &IdentifierSet) {
    debug_assert!(self.uses_shared_module_chunks());
    if self.modules.len() > modules.len() {
      // The original intersection walks `modules` in this case. Remove while
      // walking the same set to avoid probing the group twice per match.
      self.remove_modules(modules.iter().copied());
    } else {
      // Preserve the smaller group's iteration order, erasing known buckets
      // directly instead of hashing each matching module a second time.
      self.modules.retain(|module| {
        if modules.contains(module) {
          self.removed.push(*module);
          false
        } else {
          true
        }
      });
    }
  }

  /// Shrinking can only reduce a source type's size/reduction. Keep mixed-type
  /// candidates only if removing another type could leave an eligible one.
  pub fn can_recover(&mut self, cache: &CacheGroup, sizes: &ModuleSizes, chunks: usize) -> bool {
    chunks >= (cache.min_chunks as usize).max(1)
      && Self::has_recoverable_size(self.get_sizes(sizes), cache, chunks)
  }

  fn has_recoverable_size(sizes: &SplitChunkSizes, cache: &CacheGroup, chunks: usize) -> bool {
    sizes.iter().any(|(ty, size)| {
      *size > 0.0
        && *size >= cache.min_size.get(ty).copied().unwrap_or_default()
        && *size * chunks as f64
          >= cache
            .min_size_reduction
            .get(ty)
            .copied()
            .unwrap_or_default()
    })
  }

  /// Choose which dimension to delete without materializing either alternative.
  /// The caller has found an overlap; preserve each source type's subtraction order.
  fn prefer_module_removal(
    &self,
    affected: impl Iterator<Item = ModuleIdentifier>,
    remaining_chunks: usize,
    cache: &CacheGroup,
    module_sizes: &ModuleSizes,
  ) -> bool {
    let mut remaining_sizes: SmallVec<[(SourceType, f64); 2]> =
      self.sizes.iter().map(|(ty, size)| (*ty, *size)).collect();
    for module in affected {
      let sizes = &module_sizes[&module];
      for (ty, remaining) in &mut remaining_sizes {
        *remaining = (*remaining - sizes.get(ty).copied().unwrap_or_default()).max(0.0);
      }
    }
    let reduction = |ty, size: f64, chunks: usize| {
      if size >= cache.min_size.get(ty).copied().unwrap_or_default()
        && size * chunks as f64
          >= cache
            .min_size_reduction
            .get(ty)
            .copied()
            .unwrap_or_default()
      {
        size * chunks.saturating_sub(1) as f64
      } else {
        0.0
      }
    };
    let mut keep_chunks = 0.0;
    let mut keep_modules = 0.0;
    for ((ty, size), (_, remaining)) in self.sizes.iter().zip(remaining_sizes) {
      keep_chunks += reduction(ty, remaining, self.chunks.len());
      keep_modules += reduction(ty, *size, remaining_chunks);
    }
    keep_chunks > keep_modules
  }

  /// Keep main's narrowed named group when at least max(minChunks, 1) chunks remain.
  /// Otherwise drop affected modules, preserving the other modules' own chunks.
  /// Subtract committed placements in place; never fork a candidate.
  pub fn update_candidate(
    &mut self,
    placed: &ModuleChunkMap,
    cache: &CacheGroup,
    module_sizes: &ModuleSizes,
    relative_keys: &RelativeModuleKeys<'_>,
    scratch: &mut Vec<ModuleIdentifier>,
  ) -> CandidateUpdate {
    let minimum = (cache.min_chunks as usize).max(1);
    if let ModuleGroupChunks::ByModule(sources) = &mut self.module_chunks {
      let mut affected = false;
      let mut dropped_by_min = 0;
      // Partition the reusable scratch vector into dropped and kept modules.
      for module in self.modules.iter().copied() {
        scratch.push(module);
        let chunks = &sources[&module];
        if let Some(removed) = placed.get(&module)
          && !chunks.is_disjoint(removed)
        {
          affected = true;
          if chunks.difference(removed).count() < minimum {
            let last = scratch.len() - 1;
            scratch.swap(dropped_by_min, last);
            dropped_by_min += 1;
          }
        }
      }
      if !affected {
        scratch.clear();
        return CandidateUpdate::Unchanged;
      }
      if dropped_by_min == scratch.len() {
        self.remove_modules(scratch.drain(..));
        return CandidateUpdate::Discard;
      }
      let remaining_chunks = self
        .chunks
        .iter()
        .filter(|chunk| {
          scratch[dropped_by_min..].iter().all(|module| {
            sources[module].contains(chunk)
              && !placed
                .get(module)
                .is_some_and(|removed| removed.contains(chunk))
          })
        })
        .count();
      if remaining_chunks < minimum {
        scratch.retain(|module| {
          placed
            .get(module)
            .is_some_and(|removed| !sources[module].is_disjoint(removed))
        });
        self.remove_modules(scratch.drain(..));
        return if self.modules.is_empty() {
          CandidateUpdate::Discard
        } else {
          CandidateUpdate::Updated
        };
      }
      scratch.clear();
      let mut changed = false;
      sources.retain(|module, chunks| {
        let Some(removed) = placed.get(module) else {
          return true;
        };
        let before = chunks.len();
        chunks.retain(|chunk| !removed.contains(chunk));
        changed |= chunks.len() != before;
        if chunks.len() < minimum {
          self.modules.remove(module);
          self.removed.push(*module);
          self.candidate_flags |= Self::SIZE_REDUCTION_STALE;
          false
        } else {
          true
        }
      });
      if !changed {
        return CandidateUpdate::Unchanged;
      }
      if self.modules.is_empty() {
        return CandidateUpdate::Discard;
      }
      // A changed named group must not introduce consumers of a module that
      // was already extracted elsewhere. Narrow its existing support in place.
      let before = self.chunks.len();
      self
        .chunks
        .retain(|chunk| sources.values().all(|chunks| chunks.contains(chunk)));
      for chunks in sources.values_mut() {
        chunks.retain(|chunk| self.chunks.contains(chunk));
      }
      self.mark_size_reduction_stale();
      self.mark_placement_changed();
      if self.chunks.len() != before {
        self.chunk_mask = chunk_mask(self.chunks.iter());
      }
      return CandidateUpdate::Updated;
    }
    let mut changed = false;
    let mut chunks_changed = false;
    match placed {
      ModuleChunkMap::Shared { modules, chunks } => {
        let shrink_chunks = if self.chunks.len() <= minimum {
          // Any overlap invalidates the chunk remainder. Keep the original
          // first-hit check and module-deletion path without counting chunks.
          if self.chunks.is_disjoint(chunks) {
            return CandidateUpdate::Unchanged;
          }
          if self.modules.is_subset(modules) {
            return CandidateUpdate::Discard;
          }
          false
        } else {
          // Finish deferred size bookkeeping before borrowing both iterators.
          self.get_sizes(module_sizes);
          let mut overlap = self.chunks.intersection(chunks);
          if overlap.next().is_none() {
            return CandidateUpdate::Unchanged;
          }
          let mut affected = self.modules.intersection(modules).copied();
          let Some(first) = affected.next() else {
            return CandidateUpdate::Unchanged;
          };
          // Count only candidates that share a module. Both first-hit checks
          // continue their existing iterators instead of starting another scan.
          let remaining = self.chunks.len() - 1 - overlap.count();
          if remaining >= minimum && Self::has_recoverable_size(&self.sizes, cache, remaining) {
            !self.prefer_module_removal(
              std::iter::once(first).chain(affected),
              remaining,
              cache,
              module_sizes,
            )
          } else {
            if self.modules.is_subset(modules) {
              return CandidateUpdate::Discard;
            }
            false
          }
        };
        if shrink_chunks {
          self.chunks.retain(|chunk| !chunks.contains(chunk));
          self.mark_placement_changed();
          changed = true;
          chunks_changed = true;
        } else {
          // The original module deletion is the viable or more beneficial update.
          let before = self.modules.len();
          self.remove_shared_modules(modules);
          changed = self.modules.len() != before;
        }
      }
      ModuleChunkMap::ByModule(placed) => {
        scratch.extend(
          placed
            .keys()
            .filter(|module| self.modules.contains(module))
            .copied(),
        );
        scratch.sort_by_cached_key(|&module| (relative_keys.get(module), module));
        for module in scratch.iter().copied() {
          let removed = &placed[&module];
          let overlap = self.chunks.intersection(removed).count();
          if overlap == 0 {
            continue;
          }
          changed = true;
          let remaining = self.chunks.len() - overlap;
          if self.can_recover(cache, module_sizes, remaining)
            && !self.prefer_module_removal(std::iter::once(module), remaining, cache, module_sizes)
          {
            self.chunks.retain(|chunk| !removed.contains(chunk));
            self.mark_placement_changed();
            chunks_changed = true;
          } else {
            self.remove_module(module);
          }
        }
      }
    }
    if changed {
      if self.modules.is_empty() {
        return CandidateUpdate::Discard;
      }
      // Pending candidates have not selected a reused destination, so their
      // shared per-module support is exactly the updated candidate support.
      self.module_chunks = ModuleGroupChunks::Shared(None);
      if chunks_changed {
        self.chunk_mask = chunk_mask(self.chunks.iter());
      }
      CandidateUpdate::Updated
    } else {
      CandidateUpdate::Unchanged
    }
  }

  pub fn rebuild_chunks(&mut self) {
    let ModuleGroupChunks::ByModule(module_chunks) = &self.module_chunks else {
      return;
    };
    self.chunks.clear();
    self
      .chunks
      .extend(module_chunks.values().flatten().copied());
  }

  pub fn prepare_for_selection(&mut self, module_sizes: &ModuleSizes) {
    self.chunk_mask = chunk_mask(self.chunks.iter());
    let mut sizes = SizeAccumulator {
      sizes: &mut self.sizes,
      cached: None,
    };
    let mut total_size = 0.0;
    for module in &self.modules {
      let source_sizes = module_sizes.get(module).expect("should have module size");
      self.has_modules_without_source_types |= source_sizes.is_empty();
      for (ty, s) in source_sizes.iter() {
        *sizes.get(*ty) += s;
        total_size += s;
      }
    }
    sizes.finish();
    if self.uses_shared_module_chunks() {
      self.size_reduction = total_size;
    }
  }

  pub(super) fn initial_module_count(&self) -> usize {
    self.modules.len() + self.removed.len()
  }

  fn sorted_initial_modules(
    &mut self,
    relative_keys: &RelativeModuleKeys<'_>,
    ranks: Option<&LocalModuleRanks>,
  ) -> &SortedModules {
    self.modules_for_compare.get_or_insert_with(|| {
      let original = self.modules.iter().chain(&self.removed);
      let count = self.modules.len() + self.removed.len();
      if let Some(ranks) = ranks {
        let mut sorted = Vec::with_capacity(count);
        if original.clone().all(|id| {
          let rank = ranks.by_index[relative_keys.indices[id]];
          if rank == u32::MAX {
            return false;
          }
          sorted.push(rank);
          true
        }) {
          sorted.sort_unstable();
          return SortedModules::Ranks(sorted);
        }
      }
      let mut sorted = Vec::with_capacity(count);
      sorted.extend(original.map(|&id| relative_keys.get(id)));
      sorted.sort_unstable();
      SortedModules::Names(sorted)
    })
  }

  pub fn may_have_chunks_in_mask(&self, mask: u64) -> bool {
    self.chunk_mask & mask != 0
  }

  pub fn get_cache_group<'a>(&self, cache_groups: &'a [CacheGroup]) -> &'a CacheGroup {
    &cache_groups[self.cache_group_index as usize]
  }

  pub fn get_size_reduction(&mut self, module_sizes: &ModuleSizes) -> f64 {
    let ModuleGroupChunks::ByModule(module_chunks) = &self.module_chunks else {
      self.get_sizes(module_sizes);
      return self.size_reduction * self.chunks.len().saturating_sub(1) as f64;
    };
    if self.candidate_flags & Self::SIZE_REDUCTION_STALE != 0 {
      self.size_reduction =
        get_named_group_size_reduction(&self.modules, module_chunks, module_sizes);
      self.candidate_flags &= !Self::SIZE_REDUCTION_STALE;
    } else {
      // Every mutation of a named group's modules or selected chunks must mark the cache stale.
      debug_assert_eq!(
        self.size_reduction,
        get_named_group_size_reduction(&self.modules, module_chunks, module_sizes),
        "named size reduction cache is stale; a mutation path forgot to invalidate it",
      );
    }
    self.size_reduction
  }

  pub fn get_sizes(&mut self, module_sizes: &ModuleSizes) -> &SplitChunkSizes {
    if self.accounted_removals == self.removed.len() {
      return &self.sizes;
    }
    let mut sizes = SizeAccumulator {
      sizes: &mut self.sizes,
      cached: None,
    };
    let mut total_size = self.size_reduction;
    for module in &self.removed[self.accounted_removals..] {
      let module_sizes = module_sizes.get(module).expect("should have module size");
      for (ty, s) in module_sizes.iter() {
        let size = sizes.get(*ty);
        *size -= s;
        *size = size.max(0.0);
        total_size -= s;
      }
    }
    if self.modules_for_compare.is_some() {
      self.removed.clear();
      self.accounted_removals = 0;
    } else {
      self.accounted_removals = self.removed.len();
    }

    sizes.finish();
    // A named group keeps its own size reduction in the slot instead.
    if self.uses_shared_module_chunks() {
      self.size_reduction = total_size;
    }
    &self.sizes
  }
}

/// Each module of a named group saves its size once for every selected chunk beyond the first.
fn get_named_group_size_reduction(
  modules: &IdentifierSet,
  module_chunks: &IdentifierMap<FxHashSet<ChunkUkey>>,
  module_sizes: &ModuleSizes,
) -> f64 {
  modules
    .iter()
    .map(|module| {
      let chunks = module_chunks
        .get(module)
        .expect("should have selected module chunks");
      let size: f64 = module_sizes
        .get(module)
        .expect("should have module size")
        .values()
        .sum();
      size * chunks.len().saturating_sub(1) as f64
    })
    .sum()
}

pub(crate) fn compare_entries(
  a: &mut ModuleGroup,
  b: &mut ModuleGroup,
  module_sizes: &ModuleSizes,
) -> f64 {
  // 1. by priority
  // no need to compare priority anymore because we already pick all cache groups with same priority
  // let diff_priority = a.cache_group_priority - b.cache_group_priority;
  // if diff_priority != 0f64 {
  //   return diff_priority;
  // }
  // 2. by number of chunks
  let a_chunks_len = a.chunks.len();
  let b_chunks_len = b.chunks.len();
  let diff_count = a_chunks_len as f64 - b_chunks_len as f64;
  if diff_count != 0f64 {
    return diff_count;
  }

  // 3. by size reduction
  let a_size_reduce = a.get_size_reduction(module_sizes);
  let b_size_reduce = b.get_size_reduction(module_sizes);
  let diff_size_reduce = a_size_reduce - b_size_reduce;
  if diff_size_reduce != 0f64 {
    return diff_size_reduce;
  }

  // 4. by cache group index
  let index_diff = b.cache_group_index as f64 - a.cache_group_index as f64;
  if index_diff != 0f64 {
    return index_diff;
  }

  // 5. by number of modules
  let modules_a_len = a.modules.len();
  let modules_b_len = b.modules.len();
  modules_a_len as f64 - modules_b_len as f64
}

pub(crate) fn compare_tied_entries(
  (a_key, a): (&ModuleGroupKey, &mut ModuleGroup),
  (b_key, b): (&ModuleGroupKey, &mut ModuleGroup),
  relative_keys: &RelativeModuleKeys<'_>,
  ranks: Option<&LocalModuleRanks>,
) -> Ordering {
  a.sorted_initial_modules(relative_keys, ranks)
    .compare(
      b.sorted_initial_modules(relative_keys, ranks),
      relative_keys,
    )
    .then_with(|| a_key.cmp(b_key))
}
