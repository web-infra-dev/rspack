use std::fmt::Debug;

use rspack_paths::Utf8Path;

/// The file system the compiler reads from while watching.
///
/// It may layer virtual modules on top of the real disk, so a path can "exist"
/// here while being absent from disk. The watcher consults it to decide whether
/// a path absent from disk is really missing/removed or still exists virtually
/// (a virtual module is never on disk and must not be reported as removed).
pub trait WatchInputFileSystem: Debug + Send + Sync {
  /// Whether `path` exists in the watch input file system.
  fn exists(&self, path: &Utf8Path) -> bool;
}

/// Default [`WatchInputFileSystem`] backed by the real disk only.
#[derive(Debug, Default)]
pub struct DiskInputFileSystem;

impl WatchInputFileSystem for DiskInputFileSystem {
  fn exists(&self, path: &Utf8Path) -> bool {
    path.exists()
  }
}
