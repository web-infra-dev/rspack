use std::{ops::Deref, sync::Arc, time::Duration};

use rspack_paths::InternedPathSet;
use rspack_util::concat_string;
use rustc_hash::FxHashMap;

use super::{
  CacheFacade, CacheInfo, CacheKey, CacheValue, Etag, IdleFileCache, MemoryCache,
  MemoryCacheGetResult,
  cache_value::CacheValueData,
  namespace,
  statistics::{CacheCounters, CacheStatistics},
};
use crate::{CacheOptions, InfrastructureLogger, RuntimeNames};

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
  logger: Arc<InfrastructureLogger>,
  statistics: Arc<CacheStatistics>,
  /// The runtime names shared by every compiler that uses this cache, so a
  /// cached value's runtime specs stay in the requesting compiler's id space.
  runtime_names: Arc<RuntimeNames>,
}

impl Cache {
  /// Creates storage from the configured memory and filesystem caches.
  pub fn new(
    memory_cache: Option<MemoryCache>,
    idle_file_cache: Option<IdleFileCache>,
    logger: Arc<InfrastructureLogger>,
    runtime_names: Arc<RuntimeNames>,
  ) -> Self {
    Self {
      storage: CacheStorage {
        memory_cache,
        idle_file_cache,
      },
      logger,
      statistics: Default::default(),
      runtime_names,
    }
  }

  pub fn new_disabled(logger: Arc<InfrastructureLogger>) -> Self {
    Self::new(None, None, logger, Arc::new(RuntimeNames::default()))
  }

  pub fn logger(&self) -> &InfrastructureLogger {
    &self.logger
  }

  pub fn runtime_names(&self) -> &Arc<RuntimeNames> {
    &self.runtime_names
  }

  pub fn get<T: CacheValueData>(&self, key: CacheKey, etag: Option<Etag>) -> Option<CacheValue<T>> {
    let storage = &self.storage;
    if let Some(memory_cache) = &storage.memory_cache {
      match memory_cache.get(&key, etag.as_ref()) {
        MemoryCacheGetResult::Hit(value) => {
          if let Some(file_cache) = &storage.idle_file_cache {
            file_cache.touch(&key);
          }
          return Some(value);
        }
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

  pub fn is_enabled(&self) -> bool {
    self.storage.memory_cache.is_some() || self.storage.idle_file_cache.is_some()
  }

  pub fn has_file_cache(&self) -> bool {
    self.storage.idle_file_cache.is_some()
  }

  pub fn shutdown_blocking(&mut self) {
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
  enabled: bool,
}

impl Deref for CompilerCache {
  type Target = Cache;

  fn deref(&self) -> &Self::Target {
    &self.cache
  }
}

impl CompilerCache {
  pub fn new(cache: Arc<Cache>, compiler_path: Arc<str>, options: &CacheOptions) -> Self {
    Self {
      // Child compilers share storage but can disable caching independently.
      enabled: !matches!(options, CacheOptions::Disabled) && cache.is_enabled(),
      cache,
      compiler_path,
    }
  }

  pub(crate) fn counters(&self, name: &str) -> Arc<CacheCounters> {
    self
      .cache
      .statistics()
      .register(concat_string!(self.compiler_path, "|", name).into())
  }

  fn is_namespace_enabled(&self, name: &str) -> bool {
    const DISABLED_NAMESPACES: &[&str] = &[namespace::RESOLVER];
    self.enabled && !DISABLED_NAMESPACES.contains(&name)
  }

  pub fn facade(&self, name: &str) -> Option<CacheFacade> {
    if !self.is_namespace_enabled(name) {
      return None;
    }
    let cache_name = [self.compiler_path.as_ref(), name].join("|");
    Some(CacheFacade::new(Arc::clone(&self.cache), cache_name.into()))
  }

  pub fn cache_info(&self) -> FxHashMap<String, CacheInfo> {
    self.cache.statistics().snapshot()
  }
}
