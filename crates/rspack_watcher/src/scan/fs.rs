use std::{io::ErrorKind, time::SystemTime};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path, Utf8PathBuf as PathBuf};

use crate::{
  link_resolver::strip_windows_verbatim, time::metadata_mtime, watcher_manager::os_dir_path,
};

pub(super) const EBUSY_MAX_RETRIES: u32 = 5;

pub(crate) fn canonicalize_utf8(path: &Path) -> std::io::Result<PathBuf> {
  Ok(strip_windows_verbatim(
    std::fs::canonicalize(path)?.assert_utf8(),
  ))
}

pub(crate) enum ContextSymlinkTarget {
  File {
    target: InternedPath,
    mtime: Option<SystemTime>,
  },
  Directory {
    target: InternedPath,
    mtime: Option<SystemTime>,
  },
  Dangling {
    target: InternedPath,
  },
}

pub(super) enum ScannedEntryKind {
  File {
    mtime: SystemTime,
    symlink_target: Option<ContextSymlinkTarget>,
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
/// directory and external file symlinks (or records unresolved external targets
/// as `Dangling` so recovery can re-attach when they appear), excluding links
/// into their own directory, links pointing above themselves, or symlink cycles.
pub(crate) fn resolve_context_symlink(
  os_path: &Path,
  path: &InternedPath,
  real_dir: &Path,
) -> Option<ContextSymlinkTarget> {
  if let Ok(target) = canonicalize_utf8(os_path) {
    if is_excluded_context_target(path, real_dir, target.as_path()) {
      return None;
    }
    let meta = std::fs::metadata(&target).ok()?;
    return classify_resolved_symlink_target(InternedPath::from(target), &meta);
  }

  if std::fs::read_link(os_path).is_err() {
    return None;
  }

  let mut resolver = crate::link_resolver::LinkResolver::default();
  let resolved = resolver.resolve(path);
  if resolver.had_cycle() || resolved.len() <= 1 {
    return None;
  }
  let target = resolved[0].clone();
  if is_excluded_context_target(path, real_dir, target.as_path()) {
    return None;
  }
  if let Ok(meta) = std::fs::metadata(os_dir_path(&target).as_ref()) {
    return classify_resolved_symlink_target(target, &meta);
  }
  Some(ContextSymlinkTarget::Dangling { target })
}

fn is_excluded_context_target(path: &InternedPath, real_dir: &Path, target: &Path) -> bool {
  let into_own_directory = target.parent() == Some(real_dir);
  let above_itself = path
    .file_name()
    .is_some_and(|name| real_dir.join(name).starts_with(target));
  into_own_directory || above_itself
}

fn classify_resolved_symlink_target(
  target: InternedPath,
  meta: &std::fs::Metadata,
) -> Option<ContextSymlinkTarget> {
  if meta.is_dir() {
    Some(ContextSymlinkTarget::Directory {
      target,
      mtime: meta.modified().ok(),
    })
  } else if meta.is_file() {
    Some(ContextSymlinkTarget::File {
      target,
      mtime: metadata_mtime(meta),
    })
  } else {
    None
  }
}

/// Resolves a symlink inside `owner_dir` on a live disk event by canonicalizing
/// `owner_dir` first so cycle/same-dir checks match `scan/fs.rs`.
pub(crate) fn resolve_context_symlink_in_dir(
  owner_dir: &InternedPath,
  path: &InternedPath,
) -> Option<ContextSymlinkTarget> {
  let real_dir = canonicalize_utf8(os_dir_path(owner_dir).as_ref()).ok()?;
  let os_path = os_dir_path(path);
  resolve_context_symlink(&os_path, path, real_dir.as_path())
}

fn metadata_birthtime(meta: &std::fs::Metadata) -> SystemTime {
  meta
    .created()
    .or_else(|_| meta.modified())
    .unwrap_or(SystemTime::UNIX_EPOCH)
}

fn stat_scanned_entry(
  real_dir: Option<&PathBuf>,
  path: InternedPath,
  follow_target_mtime: bool,
) -> Option<ScannedEntry> {
  let os_path = os_dir_path(&path);
  let own = std::fs::symlink_metadata(&*os_path).ok()?;
  let is_symlink = own.file_type().is_symlink();

  if !is_symlink && own.is_dir() {
    return Some(ScannedEntry {
      path,
      kind: ScannedEntryKind::Directory {
        birthtime: metadata_birthtime(&own),
        mtime: own.modified().ok(),
      },
    });
  }

  let symlink_target = if is_symlink && let Some(real_dir) = real_dir {
    resolve_context_symlink(&os_path, &path, real_dir.as_path())
  } else {
    None
  };

  let mtime_meta = if is_symlink && follow_target_mtime {
    std::fs::metadata(&*os_path).unwrap_or(own)
  } else {
    own
  };
  let mtime = metadata_mtime(&mtime_meta)?;
  Some(ScannedEntry {
    path,
    kind: ScannedEntryKind::File {
      mtime,
      symlink_target,
    },
  })
}

pub(super) fn read_single_directory_paths(
  dir: &InternedPath,
  follow_symlinks: bool,
  read_dir_mtime: bool,
  ancestry: &[PathBuf],
) -> std::io::Result<DirPathsResult> {
  let dir_os = os_dir_path(dir);
  let dir_mtime = read_dir_mtime
    .then(|| {
      std::fs::metadata(&*dir_os)
        .ok()
        .and_then(|meta| metadata_mtime(&meta))
    })
    .flatten();

  let real_dir = if follow_symlinks {
    match canonicalize_utf8(&dir_os) {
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

  let read_dir = match std::fs::read_dir(&*dir_os) {
    Ok(rd) => rd,
    Err(err) if is_retryable_ebusy(&err) => return Err(err),
    Err(_) => return Ok(DirPathsResult::Unreadable),
  };

  let paths = read_dir
    .flatten()
    .map(|entry| InternedPath::from(entry.path().assert_utf8()))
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
  watched_paths: &rspack_paths::InternedPathSet,
  follow_symlinks: bool,
) -> Vec<ScannedEntry> {
  let mut entries = Vec::with_capacity(paths.len());
  for path in paths {
    let follow_target_mtime = !follow_symlinks && watched_paths.contains(&path);
    if let Some(entry) = stat_scanned_entry(real_dir, path, follow_target_mtime) {
      entries.push(entry);
    }
  }
  entries
}
