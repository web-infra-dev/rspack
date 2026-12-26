use std::{
  ops::Deref,
  sync::{Arc, LazyLock, OnceLock, Weak},
  time::Duration,
};

use arc_swap::ArcSwapWeak;
use dashmap::mapref::entry::Entry;
use parking_lot::Mutex;
use rspack_paths::{InternedPath, InternedPathDashMap};

use super::{
  Cache, CompilerCache, FileCacheStrategy, IdleFileCache, MemoryCache,
  idle_file_cache::DEFAULT_IDLE_TIMEOUT,
};
use crate::{
  CacheOptions, CompilerOptions, RuntimeNames, StorageOptions,
  cache::{CacheCodec, CacheCodecContext},
};

static MEMORY_LOADER_CACHE: LazyLock<ArcSwapWeak<LoaderCache>> = LazyLock::new(Default::default);
static PERSISTENT_LOADER_CACHES: LazyLock<InternedPathDashMap<PersistentLoaderCacheEntry>> =
  LazyLock::new(Default::default);

struct PersistentLoaderCacheEntry {
  cache: Weak<LoaderCache>,
  closed: Option<Arc<OnceLock<()>>>,
}

/// Loader cache shared by compilers using the same storage.
#[derive(Debug)]
pub struct LoaderCache {
  cache: Cache,
  directory: Option<InternedPath>,
  active_builds: Mutex<usize>,
}

impl Deref for LoaderCache {
  type Target = Cache;

  fn deref(&self) -> &Self::Target {
    &self.cache
  }
}

impl LoaderCache {
  fn new(cache: Cache, directory: Option<InternedPath>) -> Arc<Self> {
    Arc::new(Self {
      cache,
      directory,
      active_builds: Mutex::default(),
    })
  }

  pub(crate) fn begin_build(self: Arc<Self>) -> LoaderCacheGuard {
    let mut active_builds = self.active_builds.lock();
    if *active_builds == 0 {
      self.end_idle();
    }
    *active_builds += 1;
    drop(active_builds);
    LoaderCacheGuard(self)
  }
}

impl Drop for LoaderCache {
  fn drop(&mut self) {
    self.cache.shutdown_blocking();
    if let Some(directory) = &self.directory
      && let Entry::Occupied(entry) = PERSISTENT_LOADER_CACHES.entry(directory.clone())
    {
      let closed = entry.remove().closed;
      if let Some(closed) = closed {
        let _ = closed.set(());
      }
    }
  }
}

/// Keeps the shared loader cache active until this module-building scope finishes.
#[derive(Debug)]
#[must_use]
pub(crate) struct LoaderCacheGuard(Arc<LoaderCache>);

impl Drop for LoaderCacheGuard {
  fn drop(&mut self) {
    let mut active_builds = self.0.active_builds.lock();
    *active_builds -= 1;
    if *active_builds == 0 {
      // Keep the count and notifications ordered across parallel module builds.
      self.0.begin_idle(Duration::ZERO);
    }
  }
}

pub(crate) fn create_loader_cache(
  options: &CompilerOptions,
  compiler_cache: &CompilerCache,
) -> Option<Arc<LoaderCache>> {
  let logger = || Arc::new(compiler_cache.logger().get_child("loader"));
  let options = match &options.cache {
    CacheOptions::Disabled => return None,
    CacheOptions::Memory { max_generations } => loop {
      let current = MEMORY_LOADER_CACHE.load();
      if let Some(cache) = current.upgrade() {
        return Some(cache);
      }

      let cache = LoaderCache::new(
        Cache::new(
          Some(MemoryCache::new(*max_generations)),
          None,
          logger(),
          Arc::new(RuntimeNames::default()),
        ),
        None,
      );
      let previous = MEMORY_LOADER_CACHE.compare_and_swap(&current, Arc::downgrade(&cache));
      if Weak::ptr_eq(&current, &previous) {
        return Some(cache);
      }
    },
    CacheOptions::Persistent(options) => options,
  };

  if !IdleFileCache::SUPPORTED && options.max_memory_generations.is_none() {
    return None;
  }

  let StorageOptions::FileSystem { directory, .. } = &options.storage;
  let location = directory.join("loader");
  let key = InternedPath::from(location.as_path());

  let entry = loop {
    match PERSISTENT_LOADER_CACHES.entry(key.clone()) {
      Entry::Vacant(entry) => break entry,
      Entry::Occupied(mut entry) => {
        if let Some(cache) = entry.get().cache.upgrade() {
          return Some(cache);
        }

        // The final owner is still closing the database. Release the entry while waiting.
        let closed = Arc::clone(entry.get_mut().closed.get_or_insert_with(Default::default));
        drop(entry);
        closed.wait();
      }
    }
  };

  let logger = logger();
  let runtime_names = Arc::new(RuntimeNames::default());
  let file_cache = IdleFileCache::SUPPORTED.then(|| {
    // Read-only policy is enforced by each compiler before storing loader results.
    let strategy = FileCacheStrategy::new(
      false,
      // Like memory generations, retention is fixed by the first compiler.
      (!options.readonly).then_some(options.max_age),
      // Ignore top-level `cache.version`; per-rule `cache.version` is part of each entry's etag.
      String::new(),
      Default::default(),
      CacheCodec::new(None, CacheCodecContext::new(runtime_names.clone())),
      // Omit FileSystemInfo to skip database-wide build dependency tracking.
      None,
      Arc::clone(&logger),
    );
    IdleFileCache::new(
      (directory.clone(), location),
      strategy,
      Arc::clone(&logger),
      Some(DEFAULT_IDLE_TIMEOUT),
      // Keep the loader cache timeout fixed for initial stores and large changes.
      Some(DEFAULT_IDLE_TIMEOUT),
      Some(DEFAULT_IDLE_TIMEOUT),
    )
  });
  let cache = LoaderCache::new(
    Cache::new(
      options.max_memory_generations.map(MemoryCache::new),
      file_cache,
      logger,
      runtime_names,
    ),
    Some(key),
  );
  entry.insert(PersistentLoaderCacheEntry {
    cache: Arc::downgrade(&cache),
    closed: None,
  });
  Some(cache)
}
