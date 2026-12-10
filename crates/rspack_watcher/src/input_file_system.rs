use std::{fmt::Debug, io, time::SystemTime};

use rspack_paths::{AssertUtf8, Utf8Path, Utf8PathBuf};

use crate::watcher_manager::os_dir_path;

/// Synchronous filesystem metadata consumed by the native watcher.
///
/// Preserves full `SystemTime` precision for `modified` and `created` so
/// watchpack's rounding and `fs_accuracy` heuristics stay exact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchFileMetadata {
  pub is_file: bool,
  pub is_dir: bool,
  pub is_symlink: bool,
  pub modified: Option<SystemTime>,
  pub created: Option<SystemTime>,
}

impl WatchFileMetadata {
  pub fn mtime(&self) -> Option<SystemTime> {
    self.modified.or(self.created)
  }

  pub fn birthtime(&self) -> SystemTime {
    self
      .created
      .or(self.modified)
      .unwrap_or(SystemTime::UNIX_EPOCH)
  }
}

impl From<&std::fs::Metadata> for WatchFileMetadata {
  fn from(meta: &std::fs::Metadata) -> Self {
    Self {
      is_file: meta.is_file(),
      is_dir: meta.is_dir(),
      is_symlink: meta.file_type().is_symlink(),
      modified: meta.modified().ok(),
      created: meta.created().ok(),
    }
  }
}

impl From<std::fs::Metadata> for WatchFileMetadata {
  fn from(meta: std::fs::Metadata) -> Self {
    Self::from(&meta)
  }
}

/// Synchronous read-only filesystem view used by `rspack_watcher`'s logical
/// inspection paths (scanning, event processing, time info, and link resolution).
///
/// Implementations may layer Rust-side virtual files over the physical disk.
/// OS kernel watch registration (`Analyzer` and `DiskWatcher`) intentionally
/// bypasses this trait and talks to the physical disk directly.
pub trait WatchInputFileSystem: Debug + Send + Sync {
  fn metadata(&self, path: &Utf8Path) -> io::Result<WatchFileMetadata>;

  fn symlink_metadata(&self, path: &Utf8Path) -> io::Result<WatchFileMetadata>;

  fn read_dir(&self, path: &Utf8Path) -> io::Result<Vec<String>>;

  fn read_link(&self, path: &Utf8Path) -> io::Result<Utf8PathBuf>;

  fn canonicalize(&self, path: &Utf8Path) -> io::Result<Utf8PathBuf>;

  fn exists(&self, path: &Utf8Path) -> bool {
    self.metadata(path).is_ok()
  }

  fn is_dir(&self, path: &Utf8Path) -> bool {
    self.metadata(path).is_ok_and(|meta| meta.is_dir)
  }
}

/// Default [`WatchInputFileSystem`] backed by the real disk only.
#[derive(Debug, Default)]
pub struct DiskInputFileSystem;

impl WatchInputFileSystem for DiskInputFileSystem {
  fn metadata(&self, path: &Utf8Path) -> io::Result<WatchFileMetadata> {
    let os_path = os_dir_path(path);
    std::fs::metadata(os_path.as_ref()).map(WatchFileMetadata::from)
  }

  fn symlink_metadata(&self, path: &Utf8Path) -> io::Result<WatchFileMetadata> {
    let os_path = os_dir_path(path);
    std::fs::symlink_metadata(os_path.as_ref()).map(WatchFileMetadata::from)
  }

  fn read_dir(&self, path: &Utf8Path) -> io::Result<Vec<String>> {
    let os_path = os_dir_path(path);
    let read_dir = std::fs::read_dir(os_path.as_ref())?;
    Ok(
      read_dir
        .flatten()
        .map(|entry| entry.file_name().assert_utf8())
        .collect(),
    )
  }

  fn read_link(&self, path: &Utf8Path) -> io::Result<Utf8PathBuf> {
    let os_path = os_dir_path(path);
    std::fs::read_link(os_path.as_ref()).map(AssertUtf8::assert_utf8)
  }

  fn canonicalize(&self, path: &Utf8Path) -> io::Result<Utf8PathBuf> {
    let os_path = os_dir_path(path);
    std::fs::canonicalize(os_path.as_ref()).map(AssertUtf8::assert_utf8)
  }
}
