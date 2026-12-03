use std::{
  io::ErrorKind,
  path::{Path, PathBuf},
  time::SystemTime,
};

use rspack_paths::InternedPath;

use crate::{time::metadata_mtime, watcher_manager::os_dir_path};

pub(super) const EBUSY_MAX_RETRIES: u32 = 5;

pub(super) enum ScannedEntryKind {
  File {
    mtime: SystemTime,
    /// Target `mtime` pre-fetched on the blocking thread when the entry is a
    /// symlink, so explicit `File` subscriptions never call `stat` under a
    /// `DashMap` lock.
    target_mtime: Option<SystemTime>,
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
  /// The path does not exist on disk at all (`symlink_metadata` failed).
  Absent,
  /// The path exists on disk (`symlink_metadata` succeeded) but cannot be read
  /// as a directory (e.g. regular file, non-directory/dangling symlink, or
  /// unreadable directory).
  NotDirectory {
    target_mtime: Option<SystemTime>,
    exists_following_links: bool,
  },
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

fn classify_unreadable_dir(
  dir_os: &Path,
  target_mtime: Option<SystemTime>,
  exists_following_links: bool,
) -> DirPathsResult {
  if std::fs::symlink_metadata(dir_os).is_ok() {
    DirPathsResult::NotDirectory {
      target_mtime,
      exists_following_links,
    }
  } else {
    DirPathsResult::Absent
  }
}

/// Resolves a symlink entry under `follow_symlinks: true` matching Watchpack's
/// initial scan: follows directory symlinks except dangling links, links into
/// their own directory, or links pointing above themselves.
///
/// Returns `(resolved_dir_metadata, target_metadata_if_already_read)`.
fn resolve_followed_symlink(
  os_path: &Path,
  path: &InternedPath,
  real_dir: &Path,
) -> (Option<std::fs::Metadata>, Option<std::fs::Metadata>) {
  let Ok(target) = std::fs::canonicalize(os_path) else {
    return (None, None);
  };
  let into_own_directory = target.parent() == Some(real_dir);
  let above_itself = path
    .file_name()
    .is_some_and(|name| real_dir.join(name).starts_with(&target));
  if into_own_directory || above_itself {
    return (None, None);
  }
  match std::fs::metadata(&target) {
    Ok(metadata) if metadata.is_dir() => (Some(metadata), None),
    Ok(metadata) => (None, Some(metadata)),
    Err(_) => (None, None),
  }
}

pub(super) fn metadata_birthtime(meta: &std::fs::Metadata) -> SystemTime {
  meta
    .created()
    .or_else(|_| meta.modified())
    .unwrap_or(SystemTime::UNIX_EPOCH)
}

fn stat_scanned_entry(real_dir: Option<&PathBuf>, path: InternedPath) -> Option<ScannedEntry> {
  let os_path = os_dir_path(&path);
  let own = std::fs::symlink_metadata(&os_path).ok()?;
  let is_symlink = own.file_type().is_symlink();

  let (followed_dir, prefetched_target) = if is_symlink && let Some(real_dir) = real_dir {
    resolve_followed_symlink(&os_path, &path, real_dir.as_path())
  } else {
    (None, None)
  };
  let meta = followed_dir.unwrap_or(own);

  if meta.is_dir() {
    let birthtime = metadata_birthtime(&meta);
    let mtime = meta.modified().ok();
    Some(ScannedEntry {
      path,
      kind: ScannedEntryKind::Directory { birthtime, mtime },
    })
  } else {
    let mtime = metadata_mtime(&meta)?;
    let target_mtime = if is_symlink {
      prefetched_target
        .or_else(|| std::fs::metadata(&os_path).ok())
        .as_ref()
        .and_then(metadata_mtime)
    } else {
      None
    };
    Some(ScannedEntry {
      path,
      kind: ScannedEntryKind::File {
        mtime,
        target_mtime,
      },
    })
  }
}

pub(super) fn read_single_directory_paths(
  dir: &InternedPath,
  follow_symlinks: bool,
  ancestry: &[PathBuf],
) -> std::io::Result<DirPathsResult> {
  let dir_os = os_dir_path(dir);
  let dir_meta = std::fs::metadata(&dir_os).ok();
  let exists_following_links = dir_meta.is_some();
  let dir_mtime = dir_meta.as_ref().and_then(metadata_mtime);

  let real_dir = if follow_symlinks {
    match std::fs::canonicalize(&dir_os) {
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
      Err(_) => {
        return Ok(classify_unreadable_dir(
          &dir_os,
          dir_mtime,
          exists_following_links,
        ));
      }
    }
  } else {
    None
  };

  let read_dir = match std::fs::read_dir(&dir_os) {
    Ok(rd) => rd,
    Err(err) if is_retryable_ebusy(&err) => return Err(err),
    Err(_) => {
      return Ok(classify_unreadable_dir(
        &dir_os,
        dir_mtime,
        exists_following_links,
      ));
    }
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
    if let Some(entry) = stat_scanned_entry(real_dir, path) {
      entries.push(entry);
    }
  }
  entries
}
