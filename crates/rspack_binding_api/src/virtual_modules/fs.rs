use std::{
  fmt::Debug,
  sync::{Arc, RwLock},
};

use rspack_fs::{Error, FileMetadata, FilePermissions, ReadableFileSystem, Result};
use rspack_paths::{Utf8Path, Utf8PathBuf};

use crate::virtual_modules::VirtualFileStore;

pub struct VirtualFileSystem {
  real_fs: Arc<dyn ReadableFileSystem>,
  virtual_file_store: Arc<RwLock<dyn VirtualFileStore>>,
}

impl VirtualFileSystem {
  pub fn new(
    real_fs: Arc<dyn ReadableFileSystem>,
    virtual_file_store: Arc<RwLock<dyn VirtualFileStore>>,
  ) -> Self {
    Self {
      real_fs,
      virtual_file_store,
    }
  }

  // Share the locked lookup between synchronous and asynchronous reads.
  // Return owned values so no lock is held during a real file system call.
  #[inline(never)]
  fn virtual_content(&self, path: &Utf8Path) -> Option<Vec<u8>> {
    self
      .virtual_file_store
      .read()
      .ok()?
      .get_file_content(path)
      .cloned()
  }

  #[inline(never)]
  fn virtual_metadata(&self, path: &Utf8Path) -> Option<FileMetadata> {
    self.virtual_file_store.read().ok()?.get_file_metadata(path)
  }

  #[inline(never)]
  fn virtual_entries(&self, dir: &Utf8Path) -> Option<Vec<String>> {
    self.virtual_file_store.read().ok()?.read_dir(dir)
  }
}

fn merge_entries(
  real: Result<Vec<String>>,
  virtual_entries: Option<Vec<String>>,
) -> Result<Vec<String>> {
  let Some(mut entries) = virtual_entries else {
    return real;
  };
  let mut list = real.unwrap_or_default();
  list.append(&mut entries);
  Ok(list)
}

impl Debug for VirtualFileSystem {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("VirtualFileSystem")
      .field("virtual_file_store", &"<VirtualFileStore>")
      .field("real_fs", &"<ReadableFileSystem>")
      .finish()
  }
}

#[async_trait::async_trait]
impl ReadableFileSystem for VirtualFileSystem {
  async fn read(&self, path: &Utf8Path) -> Result<Vec<u8>> {
    if let Some(content) = self.virtual_content(path) {
      return Ok(content);
    }

    self.real_fs.read(path).await
  }

  fn read_sync(&self, path: &Utf8Path) -> Result<Vec<u8>> {
    if let Some(content) = self.virtual_content(path) {
      return Ok(content);
    }

    self.real_fs.read_sync(path)
  }

  fn is_virtual(&self, path: &Utf8Path) -> bool {
    self
      .virtual_file_store
      .read()
      .is_ok_and(|store| store.contains(path))
      || self.real_fs.is_virtual(path)
  }

  async fn metadata(&self, path: &Utf8Path) -> Result<FileMetadata> {
    if let Some(metadata) = self.virtual_metadata(path) {
      return Ok(metadata);
    }

    self.real_fs.metadata(path).await
  }

  fn metadata_sync(&self, path: &Utf8Path) -> Result<FileMetadata> {
    if let Some(metadata) = self.virtual_metadata(path) {
      return Ok(metadata);
    }

    self.real_fs.metadata_sync(path)
  }

  async fn symlink_metadata(&self, path: &Utf8Path) -> Result<FileMetadata> {
    if let Some(metadata) = self.virtual_metadata(path) {
      return Ok(metadata);
    }

    self.real_fs.symlink_metadata(path).await
  }

  async fn read_link(&self, path: &Utf8Path) -> Result<Utf8PathBuf> {
    if let Ok(store) = self.virtual_file_store.read()
      && store.contains(path)
    {
      return Err(Error::new(
        std::io::ErrorKind::InvalidInput,
        "virtual file is not a symbolic link",
      ));
    }

    self.real_fs.read_link(path).await
  }

  async fn canonicalize(&self, path: &Utf8Path) -> Result<Utf8PathBuf> {
    if let Ok(store) = self.virtual_file_store.read()
      && store.contains(path)
    {
      return Ok(path.to_path_buf());
    }

    self.real_fs.canonicalize(path).await
  }

  async fn read_dir(&self, dir: &Utf8Path) -> Result<Vec<String>> {
    let entries = self.virtual_entries(dir);
    merge_entries(self.real_fs.read_dir(dir).await, entries)
  }

  fn read_dir_sync(&self, dir: &Utf8Path) -> Result<Vec<String>> {
    let entries = self.virtual_entries(dir);
    merge_entries(self.real_fs.read_dir_sync(dir), entries)
  }

  async fn permissions(&self, path: &Utf8Path) -> Result<Option<FilePermissions>> {
    if let Ok(store) = self.virtual_file_store.read()
      && store.contains(path)
    {
      return Ok(Some(FilePermissions::from_mode(0o700)));
    }

    self.real_fs.permissions(path).await
  }
}
