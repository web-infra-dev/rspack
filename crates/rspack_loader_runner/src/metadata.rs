use std::sync::Arc;

use crate::LoaderFilter;

#[derive(Debug, Default)]
pub struct LoaderCacheMetadata {
  /// Serialized rule cache version (loader options and configured cache version) used as part of the cache etag.
  pub cache_version: String,
}

#[derive(Debug, Default)]
pub struct LoaderMetadata {
  pub cache: Option<LoaderCacheMetadata>,
  pub filter: Option<LoaderFilter>,
  pub parallel: bool,
  pub serialized_options: Option<Box<[u8]>>,
}

/// Shared loader metadata aligned with the loaders in the chain.
pub type LoaderMetadataList = Box<[Option<Arc<LoaderMetadata>>]>;
