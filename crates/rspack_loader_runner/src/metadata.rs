use std::sync::Arc;

use rspack_cacheable::cacheable;

use crate::LoaderFilter;

#[cacheable]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoaderParallelOptions {
  pub max_workers: Option<u32>,
}

#[cacheable]
#[derive(Debug, Default)]
pub struct LoaderCacheMetadata {
  /// Loader name used as part of the cache key.
  pub loader_name: String,
  /// Serialized loader options used as part of the cache etag.
  pub options_cache_key: String,
}

#[cacheable]
#[derive(Debug, Default)]
pub struct LoaderMetadata {
  pub cache: Option<LoaderCacheMetadata>,
  pub filter: Option<LoaderFilter>,
  pub parallel: Option<LoaderParallelOptions>,
}

/// Shared loader metadata aligned with the loaders in the chain.
pub type LoaderMetadataList = Box<[Option<Arc<LoaderMetadata>>]>;
