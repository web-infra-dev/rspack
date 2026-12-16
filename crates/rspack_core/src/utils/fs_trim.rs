use std::io::ErrorKind;

use cow_utils::CowUtils;
use rspack_error::Result;
use rspack_fs::{Error as FsError, Result as FsResult, WritableFileSystem};
use rspack_paths::Utf8Path;
use rspack_regex::RspackRegex;

use crate::KeepFunc;

pub enum KeepPattern<'a> {
  Path(&'a Utf8Path),
  Regex(&'a RspackRegex),
  Func(&'a KeepFunc),
}

impl<'a> KeepPattern<'a> {
  pub async fn try_match(&self, path: &'a Utf8Path) -> Result<bool> {
    match self {
      KeepPattern::Path(p) => Ok(path.starts_with(p)),
      KeepPattern::Regex(r) => Ok(r.test(path.as_str().cow_replace("\\", "/").as_ref())),
      KeepPattern::Func(f) => f(path.as_str().cow_replace("\\", "/").to_string()).await,
    }
  }
}

fn ignore_missing<T>(result: FsResult<T>) -> FsResult<Option<T>> {
  match result {
    Ok(value) => Ok(Some(value)),
    Err(FsError::Io(error)) if error.kind() == ErrorKind::NotFound => Ok(None),
    Err(error) => Err(error),
  }
}

/// Remove all files and directories in the given directory except the given directory
///
/// example:
/// ```
/// #[tokio::test]
/// async fn remove_dir_except() {
///   use crate::{
///     rspack_fs::{ReadableFileSystem, WritableFileSystem, WritableFileSystemExt},
///     rspack_paths::Utf8Path,
///   };
///   let fs = crate::rspack_fs::NativeFileSystem;
///
///   // adding files and directories
///   fs.create_dir_all(&Utf8Path::new("path/to/dir/except"))
///     .await
///     .unwrap();
///   fs.create_dir_all(&Utf8Path::new("path/to/dir/rm1"))
///     .await
///     .unwrap();
///   fs.create_dir_all(&Utf8Path::new("path/to/dir/rm2"))
///     .await
///     .unwrap();
///
///   let dir = Utf8Path::new("path/to/dir");
///   let except = Utf8Path::new("path/to/dir/except");
///
///   trim_dir(fs, &dir, &except).await.unwrap();
///   assert_eq!(
///     fs.read_dir(&dir).await.unwrap(),
///     vec![String::from("path/to/dir/except")]
///   );
///
///   fs.remove_dir_all(&dir).await.unwrap();
/// }
/// ```
pub async fn trim_dir<'a>(
  fs: &'a dyn WritableFileSystem,
  dir: &'a Utf8Path,
  keep: KeepPattern<'a>,
) -> FsResult<()> {
  // Follow a symlink used as the configured output path. Some file systems
  // allow writes without allowing metadata reads.
  let Ok(metadata) = fs.stat(dir).await else {
    return Ok(());
  };
  if !metadata.is_directory {
    if !keep.try_match(dir).await? {
      let _ = ignore_missing(fs.remove_file(dir).await)?;
    }
    return Ok(());
  }

  let mut queue = vec![dir.to_owned()];
  let mut visited = vec![];
  while let Some(current_dir) = queue.pop() {
    if keep.try_match(&current_dir).await? {
      visited.push(current_dir);
      continue;
    }
    let Some(items) = ignore_missing(fs.read_dir(&current_dir).await)? else {
      continue;
    };
    for item in &items {
      let path = current_dir.join(item);
      let Some(metadata) = ignore_missing(fs.lstat(&path).await)? else {
        continue;
      };
      if metadata.is_directory {
        queue.push(path);
      } else if !keep.try_match(&path).await? {
        let _ = ignore_missing(fs.remove_file(&path).await)?;
      }
    }

    visited.push(current_dir);
  }

  visited.reverse();
  for dir in visited {
    if ignore_missing(fs.read_dir(&dir).await)?.is_some_and(|items| items.is_empty()) {
      let _ = ignore_missing(fs.remove_dir_all(&dir).await)?;
    }
  }

  Ok(())
}

#[cfg(test)]
mod test {
  use rspack_fs::{MemoryFileSystem, WritableFileSystem};
  use rspack_paths::Utf8Path;

  use crate::{KeepPattern, trim_dir};

  #[tokio::test]
  async fn async_fs_test() {
    let fs = MemoryFileSystem::default();
    assert!(
      WritableFileSystem::create_dir_all(&fs, Utf8Path::new("/ex/a1/b1"))
        .await
        .is_ok()
    );

    assert!(
      WritableFileSystem::create_dir_all(&fs, Utf8Path::new("/ex/a2/b1"))
        .await
        .is_ok()
    );

    assert!(
      WritableFileSystem::create_dir_all(&fs, Utf8Path::new("/ex/a2/b2"))
        .await
        .is_ok()
    );

    assert!(
      WritableFileSystem::create_dir_all(&fs, Utf8Path::new("/ex/a3/b1"))
        .await
        .is_ok()
    );

    assert!(
      trim_dir(
        &fs,
        Utf8Path::new("/ex"),
        KeepPattern::Path(Utf8Path::new("/ex/a2"))
      )
      .await
      .is_ok()
    );

    let children = WritableFileSystem::read_dir(&fs, Utf8Path::new("/ex"))
      .await
      .unwrap();
    assert_eq!(children, vec!["a2"]);
  }
}
