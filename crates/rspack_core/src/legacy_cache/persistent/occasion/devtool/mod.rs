use std::sync::Arc;

use rayon::prelude::*;
use rspack_cacheable::{
  cacheable,
  with::{AsPreset, AsVec},
};
use rspack_error::Result;
use rspack_sources::BoxSource;
use rustc_hash::{FxHashMap, FxHashSet};

use super::{super::storage::Storage, Occasion};
use crate::{
  CompilationAsset, RayonConsumer,
  cache::{CacheCodec, CachedSourceMapDevToolPluginEntry},
};

pub const SCOPE: &str = "occasion_source_map_dev_tool_plugin";

#[cacheable]
struct Entry {
  #[cacheable(with=AsVec<AsPreset>)]
  pub append: Vec<BoxSource>,
  pub source_map: Option<SourceMapAssetEntry>,
}

#[cacheable]
struct SourceMapAssetEntry {
  pub filename: String,
  #[cacheable(with=AsPreset)]
  pub source: BoxSource,
}

/// Per-asset cache key for `SourceMapDevToolPlugin`.
///
/// This key is only used to distinguish assets inside a valid persistent cache
/// generation. It intentionally does not include `SourceMapDevToolPlugin` or
/// `output` options, even though source map output is option-dependent.
///
/// Config or option changes should invalidate the whole persistent cache
/// generation via `cache.buildDependencies` or `cache.version`. For
/// CLI-loaded configs, rspack-cli injects the resolved config file paths into
/// `cache.buildDependencies`, including files referenced by `extends`. For
/// programmatic API usage, callers that want config-only changes to invalidate
/// persistent cache are expected to provide equivalent build dependencies or
/// a cache version.
#[cacheable]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CacheKey {
  filename: String,
  version: String,
}

impl CacheKey {
  fn new(filename: &str, version: &str) -> Option<Self> {
    if version.is_empty() {
      return None;
    }
    Some(Self {
      filename: filename.to_string(),
      version: version.to_string(),
    })
  }
}

#[derive(Debug, Default)]
pub struct SourceMapDevToolPluginCache {
  // The last successful processAssets pass stays readable until this pass commits.
  entries: FxHashMap<CacheKey, CachedSourceMapDevToolPluginEntry>,
  reused: FxHashSet<CacheKey>,
  pending_writes: FxHashMap<CacheKey, CachedSourceMapDevToolPluginEntry>,
}

impl SourceMapDevToolPluginCache {
  pub(crate) fn commit(&mut self) {
    self.entries.retain(|key, _| self.reused.contains(key));
    self.entries.extend(self.pending_writes.drain());
    self.reused.clear();
  }

  pub(crate) fn rollback(&mut self) {
    self.reused.clear();
    self.pending_writes.clear();
  }

  fn cache_key(filename: &str, asset: &CompilationAsset) -> Option<CacheKey> {
    asset.get_source()?;
    CacheKey::new(filename, &asset.info.version)
  }

  #[allow(clippy::type_complexity)]
  pub fn take(
    &mut self,
    filename: &str,
    asset: &CompilationAsset,
    detach_source: bool,
  ) -> Option<(
    CompilationAsset,
    Option<(String, CompilationAsset)>,
    Vec<BoxSource>,
  )> {
    let cache_key = Self::cache_key(filename, asset)?;

    if self.reused.contains(&cache_key) {
      return None;
    }
    let restored = self
      .entries
      .get(&cache_key)?
      .restore(asset, detach_source)?;
    self.reused.insert(cache_key);
    Some(restored)
  }

  pub fn store<'a>(
    &mut self,
    items: impl IntoIterator<
      Item = (
        &'a str,
        &'a CompilationAsset,
        &'a [BoxSource],
        Option<(&'a str, &'a CompilationAsset)>,
      ),
    >,
  ) {
    for item in items {
      if let Some((key, entry)) = Self::cache_entry(item) {
        self.pending_writes.insert(key, entry);
      }
    }
  }

  fn cache_entry(
    item: (
      &str,
      &CompilationAsset,
      &[BoxSource],
      Option<(&str, &CompilationAsset)>,
    ),
  ) -> Option<(CacheKey, CachedSourceMapDevToolPluginEntry)> {
    let (filename, asset, asset_append, source_map) = item;
    let cache_key = Self::cache_key(filename, asset)?;
    let cache_entry = CachedSourceMapDevToolPluginEntry::from_assets(asset_append, source_map)?;

    Some((cache_key, cache_entry))
  }
}

#[derive(Debug)]
pub struct SourceMapDevToolPluginOccasion {
  codec: Arc<CacheCodec>,
}

impl SourceMapDevToolPluginOccasion {
  pub fn new(codec: Arc<CacheCodec>) -> Self {
    Self { codec }
  }
}

impl Occasion for SourceMapDevToolPluginOccasion {
  type CacheItem = SourceMapDevToolPluginCache;

  fn name(&self) -> &'static str {
    "source map"
  }

  #[tracing::instrument(name = "Cache::Occasion::SourceMap::reset", skip_all)]
  fn reset(&self, storage: &mut dyn Storage) {
    storage.reset(SCOPE);
  }

  #[tracing::instrument(name = "Cache::Occasion::SourceMap::save", skip_all)]
  fn save(&self, storage: &mut dyn Storage, cache_item: &SourceMapDevToolPluginCache) {
    for key in cache_item
      .entries
      .keys()
      .filter(|key| !cache_item.reused.contains(*key))
    {
      match self.codec.encode(key) {
        Ok(key) => storage.remove(SCOPE, &key),
        Err(err) => {
          tracing::warn!("source map persistent cache key encode failed: {:?}", err);
        }
      }
    }

    cache_item
      .pending_writes
      .par_iter()
      .filter_map(|(key, entry)| {
        let key_bytes = match self.codec.encode(key) {
          Ok(bytes) => bytes,
          Err(err) => {
            tracing::warn!("source map persistent cache key encode failed: {:?}", err);
            return None;
          }
        };
        let storage_entry = Entry {
          append: entry.asset_append().to_vec(),
          source_map: entry
            .source_map()
            .map(|(filename, source)| SourceMapAssetEntry {
              filename: filename.to_string(),
              source: source.clone(),
            }),
        };
        match self.codec.encode(&storage_entry) {
          Ok(bytes) => Some((key_bytes, bytes)),
          Err(err) => {
            tracing::warn!("source map persistent cache encode failed: {:?}", err);
            None
          }
        }
      })
      .consume(|(key, bytes)| {
        storage.set(SCOPE, key, bytes);
      });

    tracing::debug!(
      "saved {} and removed {} source map persistent cache entries",
      cache_item.pending_writes.len(),
      cache_item.entries.len() - cache_item.reused.len(),
    );
  }

  #[tracing::instrument(name = "Cache::Occasion::SourceMap::recovery", skip_all)]
  async fn recovery(&self, storage: &dyn Storage) -> Result<SourceMapDevToolPluginCache> {
    let items = storage.load(SCOPE).await?;
    let entries = items
      .into_par_iter()
      .filter_map(|(key, value)| {
        let key = match self.codec.decode::<CacheKey>(&key) {
          Ok(key) => key,
          Err(err) => {
            tracing::warn!("source map persistent cache key decode failed: {:?}", err);
            return None;
          }
        };
        match self.codec.decode::<Entry>(&value) {
          Ok(entry) => Some((
            key,
            CachedSourceMapDevToolPluginEntry::from_parts(
              entry.append,
              entry
                .source_map
                .map(|source_map| (source_map.filename, source_map.source)),
            ),
          )),
          Err(err) => {
            tracing::warn!("source map persistent cache decode failed: {:?}", err);
            None
          }
        }
      })
      .collect::<FxHashMap<CacheKey, CachedSourceMapDevToolPluginEntry>>();

    tracing::debug!(
      "recovered {} source map persistent cache entries",
      entries.len()
    );
    Ok(SourceMapDevToolPluginCache {
      entries,
      ..Default::default()
    })
  }
}
