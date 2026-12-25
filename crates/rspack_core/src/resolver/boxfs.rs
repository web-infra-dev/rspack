use std::{
  io::{self},
  sync::Arc,
};

use rspack_fs::{Error, FsResultToIoResultExt, ReadableFileSystem};
use rspack_paths::{Utf8Path as Path, Utf8PathBuf as PathBuf};
use rspack_resolver::{FileMetadata, FileSystem as ResolverFileSystem};

#[derive(Clone)]
pub struct BoxFS(Arc<dyn ReadableFileSystem>);

impl BoxFS {
  pub fn new(fs: Arc<dyn ReadableFileSystem>) -> Self {
    Self(fs)
  }
}
#[async_trait::async_trait]
impl ResolverFileSystem for BoxFS {
  async fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
    self.0.read(path).await.to_io_result()
  }
  async fn read_to_string(&self, path: &Path) -> std::io::Result<String> {
    match self.0.read(path).await {
      Ok(x) => String::from_utf8(x).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err)),
      Err(Error::Io(e)) => Err(e),
    }
  }
  async fn metadata(&self, path: &Path) -> io::Result<FileMetadata> {
    match self.0.metadata(path).await {
      Ok(meta) => Ok(FileMetadata {
        is_dir: meta.is_directory,
        is_file: meta.is_file,
        is_symlink: meta.is_symlink,
      }),
      Err(Error::Io(e)) => Err(e),
    }
  }

  async fn symlink_metadata(&self, path: &Path) -> io::Result<FileMetadata> {
    match self.0.symlink_metadata(path).await {
      Ok(meta) => Ok(FileMetadata {
        is_dir: meta.is_directory,
        is_file: meta.is_file,
        is_symlink: meta.is_symlink,
      }),
      Err(Error::Io(e)) => Err(e),
    }
  }

  async fn symlink_metadata_with_size(
    &self,
    path: &Path,
  ) -> io::Result<(FileMetadata, Option<std::num::NonZeroU32>)> {
    let meta = self.0.symlink_metadata(path).await.to_io_result()?;
    let size_hint = if meta.is_file && !meta.is_symlink {
      u32::try_from(meta.size)
        .ok()
        .and_then(std::num::NonZeroU32::new)
    } else {
      None
    };
    Ok((
      FileMetadata::new(meta.is_file, meta.is_directory, meta.is_symlink),
      size_hint,
    ))
  }

  async fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
    match self.0.canonicalize(path).await {
      Ok(path) => Ok(path),
      Err(Error::Io(e)) => Err(e),
    }
  }
}
