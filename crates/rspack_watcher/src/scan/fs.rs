use std::{io::ErrorKind, time::SystemTime};

use rspack_paths::{InternedPath, Utf8Path as Path, Utf8PathBuf as PathBuf};

use crate::{WatchFileMetadata, WatchInputFileSystem};

pub(super) const EBUSY_MAX_RETRIES: u32 = 5;

pub(super) enum ScannedEntryKind {
  File {
    mtime: SystemTime,
  },
  Directory {
    birthtime: SystemTime,
    mtime: Option<SystemTime>,
  },
}

pub(super) struct ScannedEntry {
  pub(super) path: InternedPath,
  pub(super) kind: ScannedEntryKind,
}

pub(super) enum DirPathsResult {
  Unreadable,
  Paths {
    real_dir: Option<PathBuf>,
    dir_mtime: Option<SystemTime>,
    paths: Vec<InternedPath>,
  },
}

pub(super) fn is_retryable_ebusy(err: &std::io::Error) -> bool {
  if err.kind() == ErrorKind::ResourceBusy {
    return true;
  }
  #[cfg(unix)]
  if err.raw_os_error() == Some(16) {
    return true;
  }
  #[cfg(windows)]
  if matches!(err.raw_os_error(), Some(32 | 33)) {
    return true;
  }
  false
}

/// Resolves a symlink entry under `follow_symlinks && nested_watching`: follows
/// directory symlinks except dangling links, links into their own directory, or
/// links pointing above themselves.
fn resolve_followed_dir_symlink(
  fs: &dyn WatchInputFileSystem,
  path: &InternedPath,
  real_dir: &Path,
) -> Option<WatchFileMetadata> {
  let target = fs.canonicalize(path.as_ref()).ok()?;
  let into_own_directory = target.parent() == Some(real_dir);
  let above_itself = path
    .file_name()
    .is_some_and(|name| real_dir.join(name).starts_with(&target));
  if into_own_directory || above_itself {
    return None;
  }
  fs.metadata(&target).ok().filter(|meta| meta.is_dir)
}

fn stat_scanned_entry(
  fs: &dyn WatchInputFileSystem,
  real_dir: Option<&PathBuf>,
  path: InternedPath,
  follow_target_mtime: bool,
) -> Option<ScannedEntry> {
  let own = fs.symlink_metadata(path.as_ref()).ok()?;
  let is_symlink = own.is_symlink;

  if is_symlink
    && let Some(real_dir) = real_dir
    && let Some(dir_meta) = resolve_followed_dir_symlink(fs, &path, real_dir.as_path())
  {
    return Some(ScannedEntry {
      path,
      kind: ScannedEntryKind::Directory {
        birthtime: dir_meta.birthtime(),
        mtime: dir_meta.modified,
      },
    });
  }

  if !is_symlink && own.is_dir {
    return Some(ScannedEntry {
      path,
      kind: ScannedEntryKind::Directory {
        birthtime: own.birthtime(),
        mtime: own.modified,
      },
    });
  }

  let mtime_meta = if is_symlink && follow_target_mtime {
    fs.metadata(path.as_ref()).unwrap_or(own)
  } else {
    own
  };
  let mtime = mtime_meta.mtime()?;
  Some(ScannedEntry {
    path,
    kind: ScannedEntryKind::File { mtime },
  })
}

pub(super) fn read_single_directory_paths(
  fs: &dyn WatchInputFileSystem,
  dir: &InternedPath,
  follow_symlinks: bool,
  read_dir_mtime: bool,
  ancestry: &[PathBuf],
) -> std::io::Result<DirPathsResult> {
  let dir_mtime = read_dir_mtime
    .then(|| fs.metadata(dir.as_ref()).ok().and_then(|meta| meta.mtime()))
    .flatten();

  let real_dir = if follow_symlinks {
    match fs.canonicalize(dir.as_ref()) {
      Ok(real) => {
        if ancestry.contains(&real) {
          return Ok(DirPathsResult::Paths {
            real_dir: None,
            dir_mtime,
            paths: Vec::new(),
          });
        }
        Some(real)
      }
      Err(err) if is_retryable_ebusy(&err) => return Err(err),
      Err(_) => return Ok(DirPathsResult::Unreadable),
    }
  } else {
    None
  };

  let entries = match fs.read_dir(dir.as_ref()) {
    Ok(entries) => entries,
    Err(err) if is_retryable_ebusy(&err) => return Err(err),
    Err(_) => return Ok(DirPathsResult::Unreadable),
  };

  let paths = entries
    .into_iter()
    .map(|name| InternedPath::from(dir.as_path().join(name)))
    .collect();

  Ok(DirPathsResult::Paths {
    real_dir,
    dir_mtime,
    paths,
  })
}

pub(super) fn stat_accepted_entries(
  fs: &dyn WatchInputFileSystem,
  real_dir: Option<&PathBuf>,
  paths: Vec<InternedPath>,
  watched_paths: &rspack_paths::InternedPathSet,
  follow_symlinks: bool,
) -> Vec<ScannedEntry> {
  let mut entries = Vec::with_capacity(paths.len());
  for path in paths {
    let follow_target_mtime = !follow_symlinks && watched_paths.contains(&path);
    if let Some(entry) = stat_scanned_entry(fs, real_dir, path, follow_target_mtime) {
      entries.push(entry);
    }
  }
  entries
}
