use rspack_paths::Utf8PathBuf;

#[derive(Debug, Clone)]
pub enum CacheOptions {
  Disabled,
  Memory {
    /// The maximum number of generations to keep in memory.
    ///
    /// For example, if `max_generations` is set to 1,
    /// the cache will be removed if it's not accessed for 1 compilation generation.
    max_generations: u32,
    passes: CachePasses,
  },
  Persistent(PersistentCacheOptions),
}

impl CacheOptions {
  pub fn memory() -> Self {
    Self::Memory {
      max_generations: 5,
      passes: CachePasses::default(),
    }
  }

  pub fn passes(&self) -> CachePasses {
    match self {
      Self::Disabled => CachePasses::NONE,
      Self::Memory { passes, .. } => *passes,
      Self::Persistent(options) => options.passes,
    }
  }
}

/// Compilation stages that can reuse cached results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CachePasses {
  pub code_generation: bool,
  pub module: bool,
  pub devtool: bool,
  pub loader: bool,
  pub minimize: bool,
  pub resolver: bool,
}

impl CachePasses {
  pub const NONE: Self = Self {
    code_generation: false,
    module: false,
    devtool: false,
    loader: false,
    minimize: false,
    resolver: false,
  };
}

impl Default for CachePasses {
  fn default() -> Self {
    Self {
      code_generation: true,
      module: true,
      devtool: true,
      loader: true,
      minimize: true,
      resolver: false,
    }
  }
}

pub type BuildDepsOptions = Vec<Utf8PathBuf>;

/// Filesystem cache storage options.
#[derive(Debug, Clone, Hash)]
pub enum StorageOptions {
  FileSystem {
    directory: Utf8PathBuf,
    location: Utf8PathBuf,
  },
}

/// Persistent cache options.
#[derive(Debug, Clone)]
pub struct PersistentCacheOptions {
  pub passes: CachePasses,
  pub build_dependencies: BuildDepsOptions,
  pub version: String,
  pub storage: StorageOptions,
  /// Reserved for portable path serialization.
  pub portable: bool,
  pub readonly: bool,
  /// Reserved for age-based eviction, in seconds. Zero represents infinity.
  pub max_age: u64,
  /// Number of generations to retain entries in the memory front cache.
  pub max_memory_generations: MaxMemoryGenerations,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaxMemoryGenerations {
  Disabled,
  Infinity,
  Finite(u32),
}

impl From<Option<u32>> for MaxMemoryGenerations {
  fn from(value: Option<u32>) -> Self {
    match value {
      Some(0) => Self::Disabled,
      Some(value) => Self::Finite(value),
      None => Self::Infinity,
    }
  }
}
