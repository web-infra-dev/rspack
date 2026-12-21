use std::fmt::Debug;

use rspack_paths::Utf8Path;

use super::Result;
use crate::WritableFileSystem;

pub trait IntermediateFileSystem:
  WritableFileSystem + IntermediateFileSystemExtras + Debug + Send + Sync
{
}

#[async_trait::async_trait]
pub trait IntermediateFileSystemExtras: Debug + Send + Sync {
  async fn rename(&self, from: &Utf8Path, to: &Utf8Path) -> Result<()>;
}
