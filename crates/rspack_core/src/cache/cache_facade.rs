use std::sync::Arc;

use rspack_util::concat_string;

use super::{
  Cache, CacheKey, CacheRecord, CacheValue, Etag, cache_value::CacheValueData,
  statistics::CacheCounters,
};

/// A namespaced view of the shared cache.
///
/// This is the minimal equivalent of webpack's `CacheFacade`: it prefixes
/// identifiers with a fixed namespace and creates item facades.
#[derive(Debug, Clone)]
pub struct CacheFacade {
  cache: Arc<Cache>,
  name: Arc<str>,
  counters: Arc<CacheCounters>,
}

impl CacheFacade {
  pub(super) fn new(cache: Arc<Cache>, name: Arc<str>) -> Self {
    let counters = cache.statistics().register(Arc::clone(&name));
    Self {
      cache,
      name,
      counters,
    }
  }

  pub(crate) fn get_child_cache(&self, name: &str) -> Self {
    Self::new(
      Arc::clone(&self.cache),
      format!("{}|{name}", self.name).into(),
    )
  }

  pub fn get_item_cache(&self, identifier: &str, etag: Option<Etag>) -> ItemCacheFacade {
    self.item_cache(self.key(identifier), etag)
  }

  pub(crate) fn get_item_cache_with_suffix(
    &self,
    identifier: &str,
    suffix: &str,
    etag: Option<Etag>,
  ) -> ItemCacheFacade {
    let key = concat_string!(self.name, "|", identifier, "|", suffix);
    self.item_cache(CacheKey::from(key), etag)
  }

  fn item_cache(&self, key: CacheKey, etag: Option<Etag>) -> ItemCacheFacade {
    ItemCacheFacade {
      cache: self.cache.clone(),
      key,
      etag,
      counters: self.counters.clone(),
    }
  }

  pub fn get<T: CacheValueData>(
    &self,
    identifier: &str,
    etag: Option<Etag>,
  ) -> Option<CacheValue<T>> {
    let value = self.cache.get(self.key(identifier), etag);
    self.record(if value.is_some() {
      CacheRecord::Hit
    } else {
      CacheRecord::Miss
    });
    value
  }

  pub fn store<T: CacheValueData>(
    &self,
    identifier: &str,
    etag: Option<Etag>,
    value: CacheValue<T>,
  ) {
    self.record(CacheRecord::Store);
    self.cache.store(self.key(identifier), etag, value)
  }

  fn key(&self, identifier: &str) -> CacheKey {
    let mut key = arrayvec::ArrayString::<512>::new();
    if self.name.len() + 1 + identifier.len() <= key.capacity() {
      key.push_str(&self.name);
      key.push('|');
      key.push_str(identifier);
      return CacheKey::new(&key);
    }
    CacheKey::from(concat_string!(self.name, "|", identifier))
  }

  fn record(&self, record: CacheRecord) {
    self.counters.record(record);
  }

  pub fn record_reuse(&self) {
    self.record(CacheRecord::Reuse);
  }
}

/// A cache facade with a fixed identifier and etag.
#[derive(Debug, Clone)]
pub struct ItemCacheFacade {
  cache: Arc<Cache>,
  key: CacheKey,
  etag: Option<Etag>,
  counters: Arc<CacheCounters>,
}

impl ItemCacheFacade {
  pub fn get<T: CacheValueData>(&self) -> Option<CacheValue<T>> {
    let value = self.cache.get(self.key.clone(), self.etag.clone());
    self.counters.record(if value.is_some() {
      CacheRecord::Hit
    } else {
      CacheRecord::Miss
    });
    value
  }

  pub fn store<T: CacheValueData>(&self, value: CacheValue<T>) {
    self.counters.record(CacheRecord::Store);
    self.cache.store(self.key.clone(), self.etag.clone(), value)
  }
}

/// A cache facade backed by multiple item caches.
///
/// Reads return the first available value. Stores write the value to every
/// item, allowing equivalent cache entries to be addressed by multiple keys.
#[derive(Debug, Clone)]
pub struct MultiItemCache {
  items: Vec<ItemCacheFacade>,
}

impl MultiItemCache {
  pub fn new(items: impl IntoIterator<Item = ItemCacheFacade>) -> Self {
    Self {
      items: items.into_iter().collect(),
    }
  }

  pub fn get<T: CacheValueData>(&self) -> Option<CacheValue<T>> {
    for item in &self.items {
      if let Some(value) = item.get() {
        return Some(value);
      }
    }
    None
  }

  pub fn store<T: CacheValueData>(&self, value: CacheValue<T>) {
    for item in &self.items {
      item.store(value.clone());
    }
  }
}
