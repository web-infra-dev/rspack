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
use rspack_paths::InternedPath;
pub use snapshot::{FileSystemInfo, Snapshot, SnapshotValidationResult};
pub use statistics::{CacheCounters, CacheInfo, CacheRecord};

use crate::{
  CompilerOptions, InfrastructureLogSink, InfrastructureLogger, MaxMemoryGenerations,
  cache::{CacheCodec, ProjectRootTable},
};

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
      return Cache::new(Some(MemoryCache::new(5)), None, logger);
    }
    crate::CacheOptions::Persistent(options) => options,
  };

  let project_root_table = options
    .portable
    .as_ref()
    .map(|portable| {
      ProjectRootTable::new(
        portable
          .project_roots
          .iter()
          .map(|(name, path)| (name.as_str(), path.clone())),
        Some(logger.clone()),
      )
    })
    .transpose()
    .expect("portable project roots should already be validated")
    .map(Arc::new);
  let codec = Arc::new(CacheCodec::new(project_root_table));
  let file_system_info = FileSystemInfo::new(
    input_filesystem,
    logger.get_child("rspack.FileSystemInfo"),
    compiler_options.snapshot.clone(),
    compiler_options.context.clone(),
    compiler_options.output.hash_function,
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
