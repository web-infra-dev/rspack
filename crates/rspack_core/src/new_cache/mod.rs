mod cache;
mod cache_facade;
mod cache_key;
mod cache_value;
mod db;
mod etag;
mod file_cache_strategy;
mod idle_file_cache;
mod loader_cache;
mod memory_cache;
pub(crate) mod snapshot;
mod statistics;
mod validator;

use std::sync::Arc;

pub use cache::{Cache, CompilerCache};
pub use cache_facade::{CacheFacade, ItemCacheFacade, MultiItemCache};
pub use cache_key::CacheKey;
pub use cache_value::CacheValue;
pub use etag::Etag;
pub use file_cache_strategy::FileCacheStrategy;
pub use idle_file_cache::IdleFileCache;
pub use loader_cache::LoaderCache;
pub(crate) use loader_cache::create_loader_cache;
pub use memory_cache::{MemoryCache, MemoryCacheGetResult};
use rspack_fs::ReadableFileSystem;
use rspack_paths::{InternedPath, RootTable};
pub use snapshot::{FileSystemInfo, Snapshot, SnapshotValidationResult};
pub use statistics::{CacheCounters, CacheInfo, CacheRecord};

use crate::{
  CompilerOptions, InfrastructureLogSink, InfrastructureLogger, Logger, MaxMemoryGenerations,
  cache::CacheCodec,
};

fn build_root_table(
  compiler_options: &CompilerOptions,
  logger: &InfrastructureLogger,
) -> Arc<RootTable> {
  let crate::CacheOptions::Persistent(options) = &compiler_options.cache else {
    return Arc::new(RootTable::empty());
  };
  let Some(roots) = options.portable.roots() else {
    return Arc::new(RootTable::empty());
  };
  let (root_table, warnings) = RootTable::new(
    roots
      .iter()
      .map(|(name, path)| (name.clone(), path.clone())),
  )
  .unwrap_or_else(|error| panic!("{error}"));
  for warning in warnings {
    logger.warn(format!(
      "Portable cache root `{}` ({}) is nested under root `{}` ({}); ignoring nested root and using shortest ancestor prefix.",
      warning.dropped_name, warning.dropped_path, warning.ancestor_name, warning.ancestor_path,
    ));
  }
  Arc::new(root_table)
}

/// Creates cache storage independently of a compiler's namespace.
pub fn create_cache(
  compiler_options: &CompilerOptions,
  input_filesystem: Arc<dyn ReadableFileSystem>,
  infrastructure_log_sink: Arc<dyn InfrastructureLogSink>,
) -> Cache {
  let logger = Arc::new(InfrastructureLogger::new(
    "rspack.cache",
    infrastructure_log_sink,
  ));
  if !compiler_options.experiments.new_cache.is_enabled() {
    return Cache::new_disabled(logger);
  }

  let options = match &compiler_options.cache {
    crate::CacheOptions::Disabled => {
      return Cache::new_disabled(logger);
    }
    crate::CacheOptions::Memory { .. } => {
      // TODO: old cache defaults to 1; change to 5 and pass max_generations to MemoryCache.
      return Cache::new(
        Some(MemoryCache::new(5)),
        None,
        Arc::new(RootTable::empty()),
        logger,
      );
    }
    crate::CacheOptions::Persistent(options) => options,
  };

  let root_table = build_root_table(compiler_options, &logger);
  let codec = Arc::new(CacheCodec::new(None));
  let file_system_info = FileSystemInfo::new(
    input_filesystem,
    logger.get_child("rspack.FileSystemInfo"),
    compiler_options.snapshot.clone(),
    compiler_options.context.clone(),
    compiler_options.output.hash_function,
    Arc::clone(&root_table),
  );
  let (base_path, database_path) = match &options.storage {
    crate::StorageOptions::FileSystem {
      directory,
      location,
    } => (directory.clone(), location.clone()),
  };
  let strategy = FileCacheStrategy::new(
    options.readonly,
    rspack_workspace::rspack_pkg_version!().to_string(),
    options.version.clone(),
    options
      .build_dependencies
      .iter()
      .map(|path| InternedPath::from(path.as_path()))
      .collect(),
    codec,
    Some(file_system_info),
    Arc::clone(&root_table),
    logger.clone(),
  );
  let idle_file_cache = IdleFileCache::new(
    (base_path, database_path),
    strategy,
    logger.clone(),
    None,
    None,
    None,
  );
  Cache::new(
    memory_cache(options.max_memory_generations),
    Some(idle_file_cache),
    root_table,
    logger,
  )
}

fn memory_cache(max_memory_generations: MaxMemoryGenerations) -> Option<MemoryCache> {
  match max_memory_generations {
    MaxMemoryGenerations::Disabled => None,
    MaxMemoryGenerations::Infinity => Some(MemoryCache::new_infinite()),
    MaxMemoryGenerations::Finite(max_generations) => Some(MemoryCache::new(max_generations)),
  }
}
