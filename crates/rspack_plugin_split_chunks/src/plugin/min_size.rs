use rayon::prelude::*;
use rspack_collections::IdentifierSet;
use rspack_core::{ChunkUkey, Compilation, ModuleIdentifier, SourceType};

use super::ModuleGroupMap;
use crate::{
  CacheGroup, SplitChunkSizes, SplitChunksPlugin,
  common::{ModuleChunkMap, ModuleSizes},
  module_group::ModuleGroup,
};

pub trait ModulesContainer {
  fn get_sizes(&mut self, module_sizes: &ModuleSizes) -> &SplitChunkSizes;
  fn get_source_types_modules(
    &self,
    source_types: &[SourceType],
    module_sizes: &ModuleSizes,
  ) -> IdentifierSet;
  fn remove_module(&mut self, module: ModuleIdentifier);
  fn modules(&self) -> &IdentifierSet;
}

impl ModulesContainer for ModuleGroup {
  fn get_sizes(&mut self, module_sizes: &ModuleSizes) -> &SplitChunkSizes {
    ModuleGroup::get_sizes(self, module_sizes)
  }

  fn get_source_types_modules(
    &self,
    source_types: &[SourceType],
    module_sizes: &ModuleSizes,
  ) -> IdentifierSet {
    ModuleGroup::get_source_types_modules(self, source_types, module_sizes)
  }

  fn remove_module(&mut self, module: ModuleIdentifier) {
    ModuleGroup::remove_module(self, module);
  }

  fn modules(&self) -> &IdentifierSet {
    &self.modules
  }
}

/// Check whether the group violates `cache_group.min_size` directly (ignoring `reuseExistingChunk` exemption).
pub(crate) fn violates_min_size(
  module_group: &mut ModuleGroup,
  cache_group: &CacheGroup,
  module_sizes: &ModuleSizes,
) -> bool {
  module_group
    .get_sizes(module_sizes)
    .iter()
    .any(|(ty, size)| {
      let min_size = cache_group.min_size.get(ty).copied().unwrap_or_default();
      *size < min_size
    })
}

impl SplitChunksPlugin {
  /// Remove source types that fail either size threshold, as a whole module set.
  /// When the group can deduplicate copies into an already-existing non-entry chunk
  /// containing the exact module set (`reuseExistingChunk: true`), no new chunk is created,
  /// so `minSize` is bypassed while `minSizeReduction` is still enforced.
  /// Return `true` if the `ModuleGroup` becomes empty.
  pub(crate) fn remove_min_size_violating_modules<T: std::fmt::Display>(
    &self,
    module_group_key: &T,
    module_group: &mut ModuleGroup,
    cache_group: &CacheGroup,
    compilation: &Compilation,
    module_sizes: &ModuleSizes,
  ) -> bool {
    loop {
      module_group.rebuild_chunks();
      let skip_min_size = self.can_reuse_existing_chunk_for_dedup(compilation, module_group);
      let chunk_count = module_group.chunks.len() as f64;
      // Apply minSizeReduction to the same source-type pruning path as minSize.
      let violating_source_types: Box<[SourceType]> = module_group
        .get_sizes(module_sizes)
        .iter()
        .filter_map(|(module_group_ty, module_group_ty_size)| {
          let cache_group_ty_min_size = if skip_min_size {
            0.0
          } else {
            cache_group
              .min_size
              .get(module_group_ty)
              .copied()
              .unwrap_or_default()
          };

          let min_reduction = cache_group
            .min_size_reduction
            .get(module_group_ty)
            .copied()
            .unwrap_or_default();
          if *module_group_ty_size < cache_group_ty_min_size
            || (*module_group_ty_size != 0.0 && *module_group_ty_size * chunk_count < min_reduction)
          {
            tracing::trace!(
              "ModuleGroup({}) has violating SourceType({:?}): size({:?}), minSize({:?}), sizeReduction({:?}), minSizeReduction({:?}), CacheGroup({})",
              module_group_key,
              module_group_ty,
              module_group_ty_size,
              cache_group_ty_min_size,
              module_group_ty_size * chunk_count,
              min_reduction,
              cache_group.key,
            );
            Some(*module_group_ty)
          } else {
            None
          }
        })
        .collect::<Box<[_]>>();

      if violating_source_types.is_empty() {
        return module_group.modules.is_empty();
      }

      // A group covered entirely by violating types will be discarded. Partial
      // matches still use the original set and its removal order below.
      if module_group.has_only_source_types(&violating_source_types) {
        return true;
      }

      // Remove modules having violating SourceType
      let violating_modules =
        module_group.get_source_types_modules(&violating_source_types, module_sizes);

      // question: After removing violating modules, the size of other `SourceType`s of this `ModuleGroup`
      // may not fit again. But Webpack seems ignore this case. Not sure if it is on purpose.
      for violating_module in violating_modules {
        module_group.remove_module(violating_module);
      }

      if !skip_min_size || module_group.modules.is_empty() {
        return module_group.modules.is_empty();
      }
      // Removing a source type for `minSizeReduction` shrank `module_group.modules`,
      // so re-evaluate whether the remaining modules still match a reusable chunk or `minSize`.
    }
  }

  pub(crate) fn get_min_remaining_size_violations(
    module_chunks: &ModuleChunkMap,
    source_chunk: ChunkUkey,
    compilation: &Compilation,
    module_sizes: &ModuleSizes,
    min_remaining_size: &SplitChunkSizes,
  ) -> Vec<SourceType> {
    let mut remaining_sizes = SplitChunkSizes::empty();
    for module in compilation
      .build_chunk_graph_artifact
      .chunk_graph
      .get_chunk_modules_identifier(&source_chunk)
    {
      // Named groups can have different source chunks for each module. Only exclude modules
      // actually moving out of this chunk after request limits and chunk conditions are applied.
      if module_chunks
        .get(module)
        .is_some_and(|chunks| chunks.contains(&source_chunk))
      {
        continue;
      }
      for (ty, size) in module_sizes
        .get(module)
        .expect("should have module size")
        .iter()
      {
        *remaining_sizes.entry(*ty).or_default() += size;
      }
    }

    min_remaining_size
      .iter()
      .filter_map(|(ty, min_size)| {
        remaining_sizes
          .get(ty)
          .is_some_and(|size| *size != 0.0 && size < min_size)
          .then_some(*ty)
      })
      .collect()
  }

  pub(crate) fn check_min_size_reduction(
    sizes: &SplitChunkSizes,
    min_size_reduction: &SplitChunkSizes,
    chunk_count: usize,
  ) -> bool {
    for (ty, min_reduction_size) in min_size_reduction.iter() {
      if *min_reduction_size == 0.0f64 {
        continue;
      }

      let Some(size) = sizes.get(ty) else {
        continue;
      };
      if *size == 0.0f64 {
        continue;
      }
      if size * (chunk_count as f64) < *min_reduction_size {
        return false;
      }
    }

    true
  }

  /// Calculate the actual reduction from module-source edges. A reused destination can be part of
  /// `module_chunks`, but it keeps the module and therefore contributes no size reduction.
  pub(crate) fn check_min_size_reduction_for_module_chunks(
    module_chunks: &ModuleChunkMap,
    destination_chunk: ChunkUkey,
    module_sizes: &ModuleSizes,
    min_size_reduction: &SplitChunkSizes,
  ) -> bool {
    for (ty, min_reduction_size) in min_size_reduction.iter() {
      if *min_reduction_size == 0.0f64 {
        continue;
      }

      let mut has_non_zero_size = false;
      let mut total_size_reduction = 0.0;
      let mut add_module_reduction = |module: &ModuleIdentifier, source_chunk_count: usize| {
        let Some(size) = module_sizes
          .get(module)
          .and_then(|module_sizes| module_sizes.get(ty))
        else {
          return;
        };
        if *size == 0.0f64 {
          return;
        }

        has_non_zero_size = true;
        total_size_reduction += size * source_chunk_count as f64;
      };
      match module_chunks {
        ModuleChunkMap::Shared { modules, chunks } => {
          let source_chunk_count = chunks.len() - usize::from(chunks.contains(&destination_chunk));
          for module in modules {
            add_module_reduction(module, source_chunk_count);
          }
        }
        ModuleChunkMap::ByModule(module_chunks) => {
          for (module, chunks) in module_chunks {
            let source_chunk_count =
              chunks.len() - usize::from(chunks.contains(&destination_chunk));
            add_module_reduction(module, source_chunk_count);
          }
        }
      }

      if has_non_zero_size && total_size_reduction < *min_reduction_size {
        return false;
      }
    }

    true
  }

  /// Affected by `splitChunks.minSize`/`splitChunks.cacheGroups.{cacheGroup}.minSize`
  // #[tracing::instrument(skip_all)]
  pub(crate) fn ensure_min_size_fit(
    &self,
    compilation: &Compilation,
    module_group_map: &mut ModuleGroupMap,
    module_sizes: &ModuleSizes,
  ) {
    let invalidated_module_groups = module_group_map
      .par_iter_mut()
      .filter_map(|(module_group_key, module_group)| {
        let cache_group = module_group.get_cache_group(&self.cache_groups);
        // Fast path
        if cache_group.min_size.is_empty() && cache_group.min_size_reduction.is_empty() {
          let _ = module_group.get_sizes(module_sizes);
          tracing::debug!(
            "ModuleGroup({}) skips `minSize` checking. Reason: min_size of CacheGroup({}) is empty",
            module_group_key,
            cache_group.key,
          );
          return None;
        }

        // A source type below minSize cannot become eligible by deleting
        // modules or chunks. Apply native pruning before retaining a candidate;
        // preserving its pre-pruning module set only duplicates invalid work.
        if self.remove_min_size_violating_modules(
          module_group_key,
          module_group,
          cache_group,
          compilation,
          module_sizes,
        ) {
          return Some(module_group_key.clone());
        }
        let chunks_len = module_group.chunks.len();
        if Self::check_min_size_reduction(
          module_group.get_sizes(module_sizes),
          &cache_group.min_size_reduction,
          chunks_len,
        ) {
          return None;
        }
        // A mixed-type candidate can recover when a later placement removes
        // the source type that fails minSizeReduction. Keep the candidate itself.
        if module_group.can_recover(cache_group, module_sizes, chunks_len) {
          module_group.set_selectable(false);
          module_group.mark_placement_changed();
          None
        } else {
          Some(module_group_key.clone())
        }
      })
      .collect::<Vec<_>>();

    let removed = invalidated_module_groups
      .into_iter()
      .filter_map(|key| {
        tracing::debug!(
          "ModuleGroup({}) is removed. Reason: empty modules cause by `minSize` checking",
          key,
        );
        module_group_map.swap_remove(&key)
      })
      .collect::<Vec<_>>();
    removed.into_par_iter().for_each(drop);
  }
}
