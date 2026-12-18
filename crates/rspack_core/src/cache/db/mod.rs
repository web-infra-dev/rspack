mod turbo;

pub type DatabaseWrite = (DatabaseFamily, super::CacheKey, Vec<u8>);

#[derive(Debug, Clone, Copy)]
pub enum CompactionMode {
  Idle,
  Shutdown,
}

#[derive(Debug, Clone, Copy)]
pub enum DatabaseFamily {
  Cache,
  Validator,
}

impl DatabaseFamily {
  pub const COUNT: usize = 2;
  pub const ALL: [Self; Self::COUNT] = [Self::Cache, Self::Validator];

  pub const fn index(self) -> usize {
    match self {
      Self::Cache => 0,
      Self::Validator => 1,
    }
  }

  pub const fn name(self) -> &'static str {
    match self {
      Self::Cache => "cache",
      Self::Validator => "validator",
    }
  }

  pub const fn initial_shard_bits(self) -> u8 {
    match self {
      // Match turbo-persistence's MAX_COLLECTOR_SHARD_BITS.
      Self::Cache => 2,
      Self::Validator => 0,
    }
  }
}

pub type DatabaseValue = turbo_persistence::ArcBytes;
pub use turbo::TurboDatabase as Database;
