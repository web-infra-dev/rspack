use std::sync::Arc;

use crate::LoaderFilter;

#[derive(Debug, Default)]
pub struct LoaderCacheMetadata {
  /// Loader name used as part of the cache key.
  pub loader_name: String,
  /// Serialized loader options used as part of the cache etag.
  pub options_cache_key: String,
}

#[derive(Debug, Default)]
pub struct LoaderMetadata {
  pub cache: Option<LoaderCacheMetadata>,
  pub filter: Option<LoaderFilter>,
  pub parallel: bool,
  pub serialized_options: Option<Result<Box<[u8]>, String>>,
}

/// Shared loader metadata aligned with the loaders in the chain.
pub type LoaderMetadataList = Box<[Option<Arc<LoaderMetadata>>]>;
