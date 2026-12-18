mod turbo;

pub type DatabaseWrite = (DatabaseFamily, super::CacheKey, Vec<u8>);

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
}

pub type DatabaseValue = turbo_persistence::ArcBytes;
pub use turbo::TurboDatabase as Database;
