use std::sync::Arc;

use crate::LoaderFilter;

#[derive(Debug, Default)]
pub struct LoaderCacheMetadata {
  /// Loader name used as part of the cache key.
  pub loader_name: String,
  /// Serialized rule cache version (loader options and configured cache version) used as part of the cache etag.
  pub cache_version: String,
}

#[derive(Debug, Default)]
pub struct LoaderMetadata {
  pub cache: Option<LoaderCacheMetadata>,
  pub filter: Option<LoaderFilter>,
  pub parallel: bool,
}

/// Shared loader metadata aligned with the loaders in the chain.
pub type LoaderMetadataList = Box<[Option<Arc<LoaderMetadata>>]>;
