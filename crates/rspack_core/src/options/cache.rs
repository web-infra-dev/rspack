use std::num::NonZeroU32;

use rspack_paths::Utf8PathBuf;

#[derive(Debug, Clone)]
pub enum CacheOptions {
  Disabled,
  Memory {
    /// Number of compilations to retain unused memory cache entries.
    max_generations: MemoryCacheGenerations,
  },
  Persistent(PersistentCacheOptions),
}

pub type BuildDepsOptions = Vec<Utf8PathBuf>;

#[derive(Debug, Clone, Hash)]
pub enum StorageOptions {
  FileSystem {
    directory: Utf8PathBuf,
    location: Utf8PathBuf,
  },
}

#[derive(Debug, Clone)]
pub struct PersistentCacheOptions {
  pub build_dependencies: BuildDepsOptions,
  pub version: String,
  pub storage: StorageOptions,
  /// Reserved for portable path serialization.
  pub portable: bool,
  pub readonly: bool,
  /// Minimum unused lifetime on disk, in seconds. Zero represents infinity.
  pub max_age: u64,
  /// Retention for the memory front cache. `None` disables the memory layer.
  pub max_memory_generations: Option<MemoryCacheGenerations>,
}

/// How long unused cache entries are retained in memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryCacheGenerations {
  Finite(NonZeroU32),
  Unlimited,
}
