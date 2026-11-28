use std::{ops::Deref, sync::Arc, time::Duration};

use rspack_paths::{InternedPathSet, RootTable};
use rustc_hash::FxHashMap;

use super::{
  CacheFacade, CacheInfo, CacheKey, CacheValue, Etag, IdleFileCache, MemoryCache,
  MemoryCacheGetResult,
  cache_value::CacheValueData,
  statistics::{CacheCounters, CacheStatistics},
};
use crate::InfrastructureLogger;

/// Storage shared by all compiler-scoped cache views.
#[derive(Debug)]
struct CacheStorage {
  memory_cache: Option<MemoryCache>,
  idle_file_cache: Option<IdleFileCache>,
}

/// Shared cache storage, independent of a compiler's namespace.
///
/// Reads follow webpack's cache stage order: memory is queried first and only
/// an unknown key falls through to the filesystem cache. Filesystem results,
/// including misses, are recorded in memory for subsequent reads.
#[derive(Debug)]
pub struct Cache {
  storage: CacheStorage,
  root_table: Arc<RootTable>,
  logger: Arc<InfrastructureLogger>,
  statistics: Arc<CacheStatistics>,
}

impl Cache {
  /// Creates storage from the configured memory and filesystem caches.
  pub fn new(
    memory_cache: Option<MemoryCache>,
    idle_file_cache: Option<IdleFileCache>,
    root_table: Arc<RootTable>,
    logger: Arc<InfrastructureLogger>,
  ) -> Self {
    Self {
      storage: CacheStorage {
        memory_cache,
        idle_file_cache,
      },
      root_table,
      logger,
      statistics: Default::default(),
    }
  }

  pub fn new_disabled(logger: Arc<InfrastructureLogger>) -> Self {
    Self::new(None, None, Arc::new(RootTable::empty()), logger)
  }

  pub fn root_table(&self) -> &Arc<RootTable> {
    &self.root_table
  }

  pub fn logger(&self) -> &InfrastructureLogger {
    &self.logger
  }

  pub fn get<T: CacheValueData>(&self, key: CacheKey, etag: Option<Etag>) -> Option<CacheValue<T>> {
    let storage = &self.storage;
    if let Some(memory_cache) = &storage.memory_cache {
      match memory_cache.get(&key, etag.as_ref()) {
        MemoryCacheGetResult::Hit(value) => return Some(value),
        MemoryCacheGetResult::Miss => return None,
        MemoryCacheGetResult::NotCached => {}
      }
    }

    let Some(file_cache) = &storage.idle_file_cache else {
      if let Some(memory_cache) = &storage.memory_cache {
        memory_cache.store_miss(key);
      }
      return None;
    };

    match file_cache.restore::<T>(key.clone(), etag.clone()) {
      Some(value) => {
        if let Some(memory_cache) = &storage.memory_cache {
          memory_cache.store(key, etag, value.clone());
        }
        Some(value)
      }
      None => {
        if let Some(memory_cache) = &storage.memory_cache {
          memory_cache.store_miss(key);
        }
        None
      }
    }
  }

  pub fn store<T: CacheValueData>(&self, key: CacheKey, etag: Option<Etag>, value: CacheValue<T>) {
    let storage = &self.storage;
    if let Some(memory_cache) = &storage.memory_cache {
      memory_cache.store(key.clone(), etag.clone(), value.clone());
    }
    if let Some(file_cache) = &storage.idle_file_cache {
      file_cache.store(key, etag, value)
    }
  }

  pub fn store_build_dependencies(&self, dependencies: InternedPathSet) {
    if let Some(file_cache) = &self.storage.idle_file_cache {
      file_cache.store_build_dependencies(dependencies);
    }
  }

  pub fn has_file_cache(&self) -> bool {
    self.storage.idle_file_cache.is_some()
  }

  pub(super) fn matches_file_cache_version(&self, version: &str) -> bool {
    self
      .storage
      .idle_file_cache
      .as_ref()
      .is_some_and(|file_cache| file_cache.matches_cache_version(version))
  }

  pub(super) fn shutdown_blocking(&mut self) {
    if let Some(file_cache) = self.storage.idle_file_cache.take() {
      file_cache.shutdown_blocking();
    }
  }

  pub fn begin_idle(&self, build_time: Duration) {
    let storage = &self.storage;
    if let Some(memory_cache) = &storage.memory_cache {
      memory_cache.start_next_generation();
    }
    if let Some(file_cache) = &storage.idle_file_cache {
      file_cache.begin_idle(build_time);
    }
  }

  pub fn end_idle(&self) {
    self.statistics.reset();
    if let Some(file_cache) = &self.storage.idle_file_cache {
      file_cache.end_idle();
    }
  }

  pub async fn shutdown(&self) {
    if let Some(file_cache) = &self.storage.idle_file_cache {
      file_cache.shutdown().await;
    }
    if let Some(memory_cache) = &self.storage.memory_cache {
      memory_cache.clear();
    }
  }

  pub fn statistics(&self) -> &CacheStatistics {
    &self.statistics
  }
}

/// A compiler's view of shared cache storage.
#[derive(Debug, Clone)]
pub struct CompilerCache {
  cache: Arc<Cache>,
  compiler_path: Arc<str>,
}

impl Deref for CompilerCache {
  type Target = Cache;

  fn deref(&self) -> &Self::Target {
    &self.cache
  }
}

impl CompilerCache {
  pub fn new(cache: Arc<Cache>, compiler_path: Arc<str>) -> Self {
    Self {
      cache,
      compiler_path,
    }
  }

  pub(crate) fn counters(&self, name: &str) -> Arc<CacheCounters> {
    self
      .cache
      .statistics()
      .register(format!("{}|{name}", self.compiler_path).into())
  }

  pub fn facade(&self, name: &str) -> CacheFacade {
    let cache_name = [self.compiler_path.as_ref(), name].join("|");
    CacheFacade::new(Arc::clone(&self.cache), cache_name.into())
  }

  pub fn cache_info(&self) -> FxHashMap<String, CacheInfo> {
    self.cache.statistics().snapshot()
  }
}
