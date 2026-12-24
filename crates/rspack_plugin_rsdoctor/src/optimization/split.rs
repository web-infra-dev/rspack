use rspack_core::{BuildChunkGraphArtifact, Compilation, PluginDriver, PluginExt};
use rspack_error::Result;
use rspack_plugin_ensure_chunk_conditions::EnsureChunkConditionsPlugin;
use rspack_plugin_merge_duplicate_chunks::MergeDuplicateChunksPlugin;
use rspack_plugin_remove_empty_chunks::RemoveEmptyChunksPlugin;
use rspack_plugin_split_chunks::{
  CacheGroup, FallbackCacheGroup, PluginOptions, SplitChunkSizes, SplitChunksNameBatchFn,
  SplitChunksPlugin,
};

/// Normalized once while the compiler owns the JS callbacks. Only inherited
/// thresholds are changed. Explicit per-group and enforced sizes stay intact.
pub struct SplitTemplate {
  pub options: PluginOptions,
  pub names: Vec<Option<SplitChunksNameBatchFn>>,
  pub inherited: Vec<(bool, bool)>,
  pub fallback_inherits: bool,
  pub merge_duplicates: bool,
  pub remove_empty: bool,
}

impl SplitTemplate {
  fn instantiate(&self, min_size: Option<u32>) -> SplitChunksPlugin {
    let sizes = |original: &SplitChunkSizes, inherited: bool| {
      let mut result = original.clone();
      if let Some(size) = min_size.filter(|_| inherited) {
        result.values_mut().for_each(|v| *v = f64::from(size));
      }
      result
    };
    let cache_groups = self
      .options
      .cache_groups
      .iter()
      .zip(&self.inherited)
      .map(|(g, &(min, remaining))| CacheGroup {
        key: g.key.clone(),
        chunk_filter: g.chunk_filter.clone(),
        test: g.test.clone(),
        r#type: g.r#type.clone(),
        layer: g.layer.clone(),
        name: g.name.clone(),
        priority: g.priority,
        min_size: sizes(&g.min_size, min),
        min_size_reduction: g.min_size_reduction.clone(),
        min_remaining_size: sizes(&g.min_remaining_size, remaining),
        enforce_size_threshold: g.enforce_size_threshold.clone(),
        reuse_existing_chunk: g.reuse_existing_chunk,
        min_chunks: g.min_chunks,
        id_hint: g.id_hint.clone(),
        max_initial_requests: g.max_initial_requests,
        max_async_requests: g.max_async_requests,
        max_async_size: g.max_async_size.clone(),
        max_initial_size: g.max_initial_size.clone(),
        filename: g.filename.clone(),
        automatic_name_delimiter: g.automatic_name_delimiter.clone(),
        used_exports: g.used_exports,
      })
      .collect();
    let f = &self.options.fallback_cache_group;
    let fallback_cache_group = FallbackCacheGroup {
      chunks_filter: f.chunks_filter.clone(),
      min_size: sizes(&f.min_size, self.fallback_inherits),
      max_async_size: f.max_async_size.clone(),
      max_initial_size: f.max_initial_size.clone(),
      automatic_name_delimiter: f.automatic_name_delimiter.clone(),
    };
    SplitChunksPlugin::new_with_name_batch_getters(
      PluginOptions {
        dedup_depth: self.options.dedup_depth,
        cache_groups,
        fallback_cache_group,
        hide_path_info: self.options.hide_path_info,
      },
      self.names.clone(),
    )
  }

  pub(super) async fn run(&self, c: &mut Compilation, min_size: Option<u32>) -> Result<()> {
    // Never dispatch the host optimizeChunks hook recursively. Its other taps
    // include the experiment itself and may have externally visible effects.
    let mut plugins = vec![EnsureChunkConditionsPlugin::default().boxed()];
    if self.merge_duplicates {
      plugins.push(MergeDuplicateChunksPlugin::default().boxed());
    }
    plugins.push(self.instantiate(min_size).boxed());
    if self.remove_empty {
      plugins.push(RemoveEmptyChunksPlugin::default().boxed());
    }
    let driver = PluginDriver::new(c.options.clone(), plugins, c.resolver_factory.clone());
    while let Some(true) = driver.compilation_hooks.optimize_chunks.call(c).await? {}
    Ok(())
  }
}

pub(super) fn restore(c: &mut Compilation, source: &BuildChunkGraphArtifact) {
  // Retain the original artifact (including the code splitter) for the host.
  // A trial needs only the graph and its lookup tables.
  let target = &mut c.build_chunk_graph_artifact;
  target.chunk_graph.clone_from(&source.chunk_graph);
  target.chunk_by_ukey.clone_from(&source.chunk_by_ukey);
  target
    .chunk_group_by_ukey
    .clone_from(&source.chunk_group_by_ukey);
  target.named_chunks.clone_from(&source.named_chunks);
  target
    .named_chunk_groups
    .clone_from(&source.named_chunk_groups);
  target.entrypoints.clone_from(&source.entrypoints);
  target
    .async_entrypoints
    .clone_from(&source.async_entrypoints);
  target.module_idx.clone_from(&source.module_idx);
}
