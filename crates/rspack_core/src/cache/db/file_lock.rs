use std::{
  fs::{self, File, TryLockError},
  io::ErrorKind,
};

use rspack_error::{Error, Result, error_bail};
use rspack_paths::{Utf8Path, Utf8PathBuf};

use super::STALE_DIRECTORY;

const LOCK_DIRECTORY: &str = "_locks";

#[derive(Debug)]
#[cfg_attr(allocative, derive(rspack_allocative::Allocative))]
pub struct FileLock {
  database_path: Utf8PathBuf,
  #[cfg_attr(allocative, allocative(skip))]
  _file: File,
}

impl FileLock {
  pub fn try_acquire(path: Utf8PathBuf, readonly: bool) -> Result<Option<Self>> {
    // Reset moves the target directory and must preserve the symlink.
    let database_path = match path.symlink_metadata() {
      Ok(meta) if meta.is_symlink() => path.canonicalize_utf8().map_err(|error| {
        Error::from(error).wrap_err(format!("Failed to resolve cache database {path}"))
      })?,
      Err(error) if error.kind() != ErrorKind::NotFound => {
        return Err(
          Error::from(error).wrap_err(format!("Failed to inspect cache database {path}")),
        );
      }
      _ => path,
    };
    let Some(name) = database_path.file_name().filter(|name| {
      !name.eq_ignore_ascii_case(LOCK_DIRECTORY) && !name.eq_ignore_ascii_case(STALE_DIRECTORY)
    }) else {
      error_bail!("Invalid cache location {database_path}");
    };

    // CURRENT is replaced on commit and the database directory moves on reset.
    let directory = database_path.with_file_name(LOCK_DIRECTORY);
    let mut options = File::options();
    options.read(true);
    if !readonly {
      fs::create_dir_all(&directory).map_err(|error| {
        Error::from(error).wrap_err(format!("Failed to create lock directory {directory}"))
      })?;
      options.write(true).create(true).truncate(false);
    }

    let lock_path = directory.join(name);
    let file = match options.open(&lock_path) {
      Ok(file) => file,
      Err(error) if readonly && error.kind() == ErrorKind::NotFound => return Ok(None),
      Err(error) => {
        return Err(Error::from(error).wrap_err(format!("Failed to open lock file {lock_path}")));
      }
    };

    let result = if readonly {
      file.try_lock_shared()
    } else {
      file.try_lock()
    };
    match result {
      Ok(()) => Ok(Some(Self {
        database_path,
        _file: file,
      })),
      Err(TryLockError::WouldBlock) => {
        error_bail!("Cache database {database_path} is already in use")
      }
      Err(TryLockError::Error(error)) => {
        Err(Error::from(error).wrap_err(format!("Failed to lock cache database {database_path}")))
      }
    }
  }

  pub fn database_path(&self) -> &Utf8Path {
    &self.database_path
  }
}
