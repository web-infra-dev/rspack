use rspack_error::Result;

use crate::cache::{
  CacheKey,
  db::{DatabaseFamily, DatabaseValue},
  file_cache_strategy::WriteBatch,
};

pub struct NoopDatabase;

impl NoopDatabase {
  pub fn new(
    _base_path: rspack_paths::Utf8PathBuf,
    _path: rspack_paths::Utf8PathBuf,
    _readonly: bool,
  ) -> Self {
    Self
  }

  pub fn open(&mut self) -> Result<()> {
    Ok(())
  }

  pub fn get(&self, _family: DatabaseFamily, _key: &CacheKey) -> Result<Option<DatabaseValue>> {
    Ok(None)
  }

  pub fn is_empty(&self) -> bool {
    true
  }

  pub fn write_batch(&self, entries: WriteBatch<'_>) -> Result<usize> {
    Ok(entries.into_iter().count())
  }

  pub fn compact(&self) -> Result<bool> {
    Ok(false)
  }

  pub fn has_unrecoverable_write_error(&self) -> bool {
    false
  }

  pub fn reset(&mut self) -> Result<()> {
    Ok(())
  }

  pub fn cleanup_stale(&self) -> Result<()> {
    Ok(())
  }

  pub fn shutdown(self) -> Result<()> {
    Ok(())
  }
}
