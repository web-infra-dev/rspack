use std::{io::ErrorKind, path::PathBuf, time::SystemTime};

use rspack_paths::InternedPath;

use crate::{time::metadata_mtime, watcher_manager::os_dir_path};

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
  Absent,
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

/// Metadata rule for directory entries matching Watchpack's initial scan:
/// without `follow_symlinks`, uses `lstat`; with `follow_symlinks`, follows
/// directory symlinks except dangling links, links into their own directory,
/// or links pointing above themselves.
fn scan_entry_metadata(
  real_dir: Option<&PathBuf>,
  path: &InternedPath,
) -> std::io::Result<std::fs::Metadata> {
  let os_path = os_dir_path(path);
  let own = std::fs::symlink_metadata(&os_path)?;
  let Some(real_dir) = real_dir.filter(|_| own.file_type().is_symlink()) else {
    return Ok(own);
  };
  let Ok(target) = std::fs::canonicalize(&os_path) else {
    return Ok(own);
  };
  let into_own_directory = target.parent() == Some(real_dir.as_path());
  let above_itself = path
    .file_name()
    .is_some_and(|name| real_dir.join(name).starts_with(&target));
  if into_own_directory || above_itself {
    return Ok(own);
  }
  match std::fs::metadata(&target) {
    Ok(metadata) if metadata.is_dir() => Ok(metadata),
    _ => Ok(own),
  }
}

pub(super) fn read_single_directory_paths(
  dir: &InternedPath,
  follow_symlinks: bool,
  ancestry: &[PathBuf],
) -> std::io::Result<DirPathsResult> {
  let dir_os = os_dir_path(dir);
  let dir_mtime = std::fs::metadata(&dir_os)
    .ok()
    .and_then(|meta| metadata_mtime(&meta));
  let real_dir = if follow_symlinks {
    let real = std::fs::canonicalize(&dir_os)?;
    if ancestry.contains(&real) {
      return Ok(DirPathsResult::Paths {
        real_dir: None,
        dir_mtime,
        paths: Vec::new(),
      });
    }
    Some(real)
  } else {
    None
  };

  let read_dir = match std::fs::read_dir(&dir_os) {
    Ok(rd) => rd,
    Err(err) if is_retryable_ebusy(&err) => return Err(err),
    Err(_) => return Ok(DirPathsResult::Absent),
  };

  let paths = read_dir
    .flatten()
    .map(|entry| InternedPath::from(entry.path()))
    .collect();

  Ok(DirPathsResult::Paths {
    real_dir,
    dir_mtime,
    paths,
  })
}

pub(super) fn stat_accepted_entries(
  real_dir: Option<&PathBuf>,
  paths: Vec<InternedPath>,
) -> Vec<ScannedEntry> {
  let mut entries = Vec::with_capacity(paths.len());
  for path in paths {
    let Ok(meta) = scan_entry_metadata(real_dir, &path) else {
      continue;
    };
    if meta.is_dir() {
      let birthtime = meta
        .created()
        .or_else(|_| meta.modified())
        .unwrap_or(SystemTime::UNIX_EPOCH);
      let mtime = meta.modified().ok();
      entries.push(ScannedEntry {
        path,
        kind: ScannedEntryKind::Directory { birthtime, mtime },
      });
    } else if let Some(mtime) = metadata_mtime(&meta) {
      entries.push(ScannedEntry {
        path,
        kind: ScannedEntryKind::File { mtime },
      });
    }
  }
  entries
}
