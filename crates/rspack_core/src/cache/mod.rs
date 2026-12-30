mod access_history;
mod build_dependencies;
mod cache_entry;
mod cache_facade;
mod cache_key;
mod cache_value;
mod codec;
mod db;
mod etag;
mod file_cache_strategy;
mod idle_file_cache;
mod loader_cache;
mod memory_cache;
pub(crate) mod namespace;
mod package_helper;
pub(crate) mod snapshot;
mod statistics;
mod storage;
mod validator;

use std::sync::Arc;

pub(crate) use build_dependencies::Helper as BuildDependencyHelper;
pub use build_dependencies::is_node_package_path;
pub use cache_entry::{
  CachedExtractedComments, CachedMinimizeEntry, CachedMinimizeSource,
  CachedSourceMapDevToolPluginEntry,
};
pub use cache_facade::{CacheFacade, ItemCacheFacade, MultiItemCache};
pub use cache_key::CacheKey;
pub use cache_value::CacheValue;
pub(crate) use codec::runtime_names_of;
pub use codec::{CacheCodec, CacheCodecContext};
pub use etag::Etag;
pub use file_cache_strategy::FileCacheStrategy;
pub use idle_file_cache::IdleFileCache;
pub use loader_cache::LoaderCache;
pub(crate) use loader_cache::create_loader_cache;
pub use memory_cache::{MemoryCache, MemoryCacheGetResult};
pub(crate) use package_helper::PackageHelper;
use rspack_fs::ReadableFileSystem;
use rspack_paths::InternedPath;
pub use snapshot::{FileSystemInfo, Snapshot, SnapshotValidationResult};
pub use statistics::{CacheCounters, CacheInfo, CacheRecord};
pub use storage::{Cache, CompilerCache};

use crate::{CompilerOptions, InfrastructureLogSink, InfrastructureLogger, Logger, RuntimeNames};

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
  let runtime_names = Arc::new(RuntimeNames::default());
  let options = match &compiler_options.cache {
    crate::CacheOptions::Disabled => {
      return Cache::new(None, None, logger, runtime_names);
    }
    crate::CacheOptions::Memory { max_generations } => {
      return Cache::new(
        Some(MemoryCache::new(*max_generations)),
        None,
        logger,
        runtime_names,
      );
    }
    crate::CacheOptions::Persistent(options) => options,
  };

  let memory_cache = options.max_memory_generations.map(MemoryCache::new);
  if !IdleFileCache::SUPPORTED {
    return Cache::new(memory_cache, None, logger, runtime_names);
  }

  let crate::StorageOptions::FileSystem {
    directory,
    location,
  } = &options.storage;
  if location == directory || location == &directory.join("loader") {
    logger.warn(format!(
      "Cannot use {location} as a compiler cache: it overlaps the shared loader cache"
    ));
    return Cache::new(memory_cache, None, logger, runtime_names);
  }

  let file_system_info = FileSystemInfo::new(
    input_filesystem,
    logger.get_child("rspack.FileSystemInfo"),
    compiler_options.snapshot.clone(),
    compiler_options.context.clone(),
    compiler_options.output.hash_function,
  );
  let strategy = FileCacheStrategy::new(
    options.readonly,
    (!options.readonly).then_some(options.max_age),
    options.version.clone(),
    options
      .build_dependencies
      .iter()
      .map(|path| InternedPath::from(path.as_path()))
      .collect(),
    CacheCodec::new(None, CacheCodecContext::new(runtime_names.clone())),
    Some(file_system_info),
    logger.clone(),
  );
  let idle_file_cache = IdleFileCache::new(
    (directory.clone(), location.clone()),
    strategy,
    logger.clone(),
    None,
    None,
    None,
  );
  Cache::new(memory_cache, Some(idle_file_cache), logger, runtime_names)
}
