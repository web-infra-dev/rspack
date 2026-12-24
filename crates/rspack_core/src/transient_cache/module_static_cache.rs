use std::sync::{
  Arc,
  atomic::{AtomicBool, Ordering},
};

use readable_identifier::*;
use rspack_collections::IdentifierDashMap;

pub type ModuleStaticCache = Arc<ModuleStaticCacheInner>;

/// This cache is used to cache the information of modules that are not changed after `make`.
#[derive(Debug, Default)]
pub struct ModuleStaticCacheInner {
  /// this is a fast-path check to avoid hash check
  cache_enabled: AtomicBool,
  readable_identifier_cache: ReadableIdentifierCache,
}

impl ModuleStaticCacheInner {
  pub fn enable_new_cache(&self) {
    // Only cache the readable identifier of compilation context
    self.cache_enabled.store(true, Ordering::Release);
    self.readable_identifier_cache.clear();
  }

  pub fn disable_cache(&self) {
    self.cache_enabled.store(false, Ordering::Release);
    self.readable_identifier_cache.clear();
  }
  pub fn cached_readable_identifier<F: FnOnce() -> String>(
    &self,
    key: ReadableIdentifierCacheKey,
    f: F,
  ) -> Arc<str> {
    if !self.cache_enabled.load(Ordering::Acquire) {
      return f().into();
    }

    match self.readable_identifier_cache.get(&key) {
      Some(value) => value,
      None => {
        let value: Arc<str> = f().into();
        self.readable_identifier_cache.set(key, value.clone());
        value
      }
    }
  }

  pub fn ensure_cached_readable_identifier<F: FnOnce() -> String>(
    &self,
    key: ReadableIdentifierCacheKey,
    f: F,
  ) {
    if !self.cache_enabled.load(Ordering::Acquire) {
      return;
    }

    if self.readable_identifier_cache.contains(&key) {
      return;
    }

    let value: Arc<str> = f().into();
    self.readable_identifier_cache.set(key, value);
  }
}

pub(super) mod readable_identifier {
  use super::*;
  use crate::ModuleIdentifier;

  pub type ReadableIdentifierCacheKey = ModuleIdentifier;

  #[derive(Debug, Default)]
  pub struct ReadableIdentifierCache {
    cache: IdentifierDashMap<Arc<str>>,
  }

  impl ReadableIdentifierCache {
    pub fn clear(&self) {
      self.cache.clear();
    }

    pub fn get(&self, key: &ReadableIdentifierCacheKey) -> Option<Arc<str>> {
      self.cache.get(key).map(|value| value.value().clone())
    }

    pub fn contains(&self, key: &ReadableIdentifierCacheKey) -> bool {
      self.cache.contains_key(key)
    }

    pub fn set(&self, key: ReadableIdentifierCacheKey, value: Arc<str>) {
      self.cache.insert(key, value);
    }
  }
}
