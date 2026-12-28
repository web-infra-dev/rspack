mod file_lock;
mod turbo;

use rspack_error::Error;
pub use turbo::{CacheKeys, TurboDatabase as Database};
pub use turbo_persistence::hash_key;

use super::CacheKey;

const STALE_DIRECTORY: &str = "_stale";

pub enum OpenResult {
  Opened(Database),
  Recovered(Database, Error),
  MissingLockFile,
}

pub enum DatabaseWrite {
  Put(DatabaseFamily, CacheKey, Vec<u8>),
  Delete(DatabaseFamily, CacheKey),
}

#[derive(Debug, Clone, Copy)]
pub enum CompactionMode {
  Idle,
  Shutdown,
}

#[derive(Debug, Clone, Copy)]
pub enum DatabaseFamily {
  Cache,
  Metadata,
}

impl DatabaseFamily {
  pub const COUNT: usize = 2;
  pub const ALL: [Self; Self::COUNT] = [Self::Cache, Self::Metadata];

  pub const fn index(self) -> usize {
    match self {
      Self::Cache => 0,
      Self::Metadata => 1,
    }
  }

  pub const fn name(self) -> &'static str {
    match self {
      Self::Cache => "cache",
      Self::Metadata => "metadata",
    }
  }

  pub const fn initial_shard_bits(self) -> u8 {
    match self {
      // Match turbo-persistence's MAX_COLLECTOR_SHARD_BITS.
      Self::Cache => 2,
      Self::Metadata => 0,
    }
  }
}

pub type DatabaseValue = turbo_persistence::ArcBytes;
