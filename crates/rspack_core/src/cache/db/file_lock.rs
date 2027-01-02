use std::{
  fs::{self, File, TryLockError},
  io::ErrorKind,
};

use rspack_error::{Error, Result, error_bail};
use rspack_paths::Utf8PathBuf;

use super::STALE_DIRECTORY;

const LOCK_DIRECTORY: &str = "_locks";

#[derive(Debug)]
#[cfg_attr(allocative, derive(rspack_allocative::Allocative))]
pub struct FileLock {
  #[cfg_attr(allocative, allocative(skip))]
  file: File,
}

impl FileLock {
  pub fn try_acquire(path: &mut Utf8PathBuf) -> Result<Self> {
    // Reset moves the target directory and must preserve the symlink.
    match path.symlink_metadata() {
      Ok(meta) if meta.is_symlink() => {
        *path = path.canonicalize_utf8().map_err(|error| {
          Error::from(error).wrap_err(format!("Failed to resolve cache database {path}"))
        })?;
      }
      Err(error) if error.kind() != ErrorKind::NotFound => {
        return Err(
          Error::from(error).wrap_err(format!("Failed to inspect cache database {path}")),
        );
      }
      _ => {}
    }
    let Some(name) = path.file_name().filter(|name| {
      !name.eq_ignore_ascii_case(LOCK_DIRECTORY) && !name.eq_ignore_ascii_case(STALE_DIRECTORY)
    }) else {
      error_bail!("Invalid cache location {path}");
    };

    // CURRENT is replaced on commit and the database directory moves on reset.
    let directory = path.with_file_name(LOCK_DIRECTORY);
    fs::create_dir_all(&directory).map_err(|error| {
      Error::from(error).wrap_err(format!("Failed to create lock directory {directory}"))
    })?;
    let lock_path = directory.join(name);
    let file = File::options()
      .read(true)
      .write(true)
      .create(true)
      .truncate(false)
      .open(&lock_path)
      .map_err(|error| {
        Error::from(error).wrap_err(format!("Failed to open lock file {lock_path}"))
      })?;

    match file.try_lock() {
      Ok(()) => Ok(Self { file }),
      Err(TryLockError::WouldBlock) => {
        error_bail!("Cache database {path} is already in use")
      }
      Err(TryLockError::Error(error)) => {
        Err(Error::from(error).wrap_err(format!("Failed to lock cache database {path}")))
      }
    }
  }
}

impl Drop for FileLock {
  fn drop(&mut self) {
    // A forked child can keep the lock alive until exec.
    let _ = self.file.unlock();
  }
}
