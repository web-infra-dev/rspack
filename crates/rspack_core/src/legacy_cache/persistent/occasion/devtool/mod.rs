use std::sync::Arc;

use rayon::prelude::*;
use rspack_cacheable::{
  cacheable,
  with::{AsPreset, AsVec},
};
use rspack_error::Result;
use rspack_sources::BoxSource;
use rustc_hash::FxHashMap;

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

#[derive(Debug)]
struct CachedAsset {
  entry: Option<CachedSourceMapDevToolPluginEntry>,
  used: bool,
}

#[derive(Debug, Default)]
pub struct SourceMapDevToolPluginCache {
  entries: FxHashMap<CacheKey, CachedAsset>,
  pending_writes: Vec<CacheKey>,
  pending_removes: Vec<CacheKey>,
}

impl SourceMapDevToolPluginCache {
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

    let cached = self.entries.get_mut(&cache_key)?;
    let restored = cached.entry.take()?.restore(asset, detach_source);
    cached.used = restored.is_some();
    restored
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
      let Some((cache_key, cache_entry)) = Self::cache_entry(item) else {
        continue;
      };

      match self.entries.entry(cache_key) {
        std::collections::hash_map::Entry::Occupied(mut occupied) => {
          if !occupied.get().used {
            self.pending_writes.push(occupied.key().clone());
          }
          occupied.insert(CachedAsset {
            entry: Some(cache_entry),
            used: true,
          });
        }
        std::collections::hash_map::Entry::Vacant(vacant) => {
          self.pending_writes.push(vacant.key().clone());
          vacant.insert(CachedAsset {
            entry: Some(cache_entry),
            used: true,
          });
        }
      }
    }
  }

  pub fn finish_compilation(&mut self) {
    // Multiple source map plugins can record disjoint sets of assets.
    // Wait for all of them before evicting entries unused by this compilation.
    self.entries.retain(|key, cached| {
      if std::mem::take(&mut cached.used) && cached.entry.is_some() {
        return true;
      }
      self.pending_removes.push(key.clone());
      false
    });
  }

  pub fn clear_pending_changes(&mut self) {
    self.pending_writes.clear();
    self.pending_removes.clear();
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
    for key in &cache_item.pending_removes {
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
      .filter_map(|key| {
        let key_bytes = match self.codec.encode(key) {
          Ok(bytes) => bytes,
          Err(err) => {
            tracing::warn!("source map persistent cache key encode failed: {:?}", err);
            return None;
          }
        };
        let entry = cache_item.entries.get(key)?.entry.as_ref()?;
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
      cache_item.pending_removes.len(),
    );
  }

  #[tracing::instrument(name = "Cache::Occasion::SourceMap::recovery", skip_all)]
  async fn recovery(&self, storage: &dyn Storage) -> Result<SourceMapDevToolPluginCache> {
    let items = storage.load(SCOPE).await?;
    let entries: FxHashMap<CacheKey, CachedAsset> = items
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
            CachedAsset {
              entry: Some(CachedSourceMapDevToolPluginEntry::from_parts(
                entry.append,
                entry
                  .source_map
                  .map(|source_map| (source_map.filename, source_map.source)),
              )),
              used: false,
            },
          )),
          Err(err) => {
            tracing::warn!("source map persistent cache decode failed: {:?}", err);
            None
          }
        }
      })
      .collect();

    tracing::debug!(
      "recovered {} source map persistent cache entries",
      entries.len()
    );
    Ok(SourceMapDevToolPluginCache {
      entries,
      pending_writes: Vec::new(),
      pending_removes: Vec::new(),
    })
  }
}
