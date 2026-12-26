use std::{io::ErrorKind, time::SystemTime};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path, Utf8PathBuf as PathBuf};

use super::pipeline::ScanContext;
use crate::{
  graph::{FileLink, engine_effects::is_path_missing_error},
  paths::os_dir_path,
  time::metadata_mtime,
};

pub(super) const EBUSY_MAX_RETRIES: u32 = 5;

pub(super) enum ScannedEntryKind {
  File {
    mtime: SystemTime,
  },
  Directory {
    birthtime: SystemTime,
    mtime: Option<SystemTime>,
  },
  Unreadable,
}

pub(super) struct ScannedEntry {
  pub(super) is_symlink: bool,
  pub(super) link_target: Option<FileLink>,
  pub(super) dir_link_real_path: Option<InternedPath>,
  pub(super) symlink_mtime: Option<SystemTime>,
  pub(super) path: InternedPath,
  pub(super) kind: ScannedEntryKind,
}

pub(super) enum DirPathsResult {
  ReplacedBySymlink,
  Unreadable {
    gone: bool,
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

pub(crate) enum ContextLink {
  File(FileLink),
  Directory(InternedPath, std::fs::Metadata),
}

/// A failed realpath leaves only the link itself in the context snapshot.
pub(crate) fn resolve_context_link(
  os_path: &Path,
  path: &InternedPath,
  real_dir: &Path,
) -> Option<ContextLink> {
  let target = std::fs::canonicalize(os_path).ok()?;
  let meta = std::fs::metadata(&target).ok()?;
  let target = crate::link_resolver::strip_windows_verbatim(target.assert_utf8());
  let into_own_directory = target.parent() == Some(real_dir);
  let above_itself = path
    .file_name()
    .is_some_and(|name| real_dir.join(name).starts_with(&target));
  if into_own_directory || above_itself {
    return None;
  }
  let target = InternedPath::from(target);
  if meta.is_dir() {
    return Some(ContextLink::Directory(target, meta));
  }
  meta
    .is_file()
    .then(|| ContextLink::File(FileLink::Resolved(target)))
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
  let own = match std::fs::symlink_metadata(&*os_path) {
    Ok(meta) => meta,
    Err(err) if is_path_missing_error(&err) => return None,
    Err(_) => {
      return Some(ScannedEntry {
        is_symlink: false,
        link_target: None,
        dir_link_real_path: None,
        symlink_mtime: None,
        path,
        kind: ScannedEntryKind::Unreadable,
      });
    }
  };
  let is_symlink = own.file_type().is_symlink();

  let link_target = if is_symlink && let Some(real_dir) = real_dir {
    match resolve_context_link(&os_path, &path, real_dir.as_path()) {
      Some(ContextLink::Directory(dir_real_path, meta)) => {
        return Some(ScannedEntry {
          is_symlink,
          path,
          link_target: None,
          dir_link_real_path: Some(dir_real_path),
          symlink_mtime: metadata_mtime(&own),
          kind: ScannedEntryKind::Directory {
            birthtime: metadata_birthtime(&meta),
            mtime: meta.modified().ok(),
          },
        });
      }
      Some(ContextLink::File(target)) => Some(target),
      None => None,
    }
  } else {
    None
  };
  if !is_symlink && own.is_dir() {
    return Some(ScannedEntry {
      is_symlink,
      path,
      link_target,
      dir_link_real_path: None,
      symlink_mtime: None,
      kind: ScannedEntryKind::Directory {
        birthtime: metadata_birthtime(&own),
        mtime: own.modified().ok(),
      },
    });
  }

  let mtime_meta = if is_symlink && follow_target_mtime {
    std::fs::metadata(&*os_path).unwrap_or(own)
  } else {
    own
  };
  let mtime = metadata_mtime(&mtime_meta)?;
  Some(ScannedEntry {
    is_symlink,
    path,
    link_target,
    dir_link_real_path: None,
    symlink_mtime: None,
    kind: ScannedEntryKind::File { mtime },
  })
}

fn is_gone_error(err: &std::io::Error, dir_os: &Path) -> bool {
  match err.kind() {
    ErrorKind::NotFound | ErrorKind::NotADirectory => true,
    ErrorKind::PermissionDenied => false,
    _ => !dir_os.is_dir(),
  }
}

pub(super) fn read_single_directory_paths(
  dir: &InternedPath,
  follow_links_in: Option<ScanContext>,
  read_dir_mtime: bool,
  ancestry: &[PathBuf],
) -> std::io::Result<DirPathsResult> {
  let dir_os = os_dir_path(dir);
  let dir_mtime = if matches!(follow_links_in, Some(ScanContext::PlainChild)) {
    match std::fs::symlink_metadata(&*dir_os) {
      Ok(meta) if meta.is_symlink() => return Ok(DirPathsResult::ReplacedBySymlink),
      Ok(meta) => read_dir_mtime.then(|| metadata_mtime(&meta)).flatten(),
      Err(err) if is_retryable_ebusy(&err) => return Err(err),
      Err(err) => {
        return Ok(DirPathsResult::Unreadable {
          gone: is_gone_error(&err, &dir_os),
        });
      }
    }
  } else if read_dir_mtime {
    std::fs::metadata(&*dir_os)
      .ok()
      .and_then(|meta| metadata_mtime(&meta))
  } else {
    None
  };

  let real_dir = if follow_links_in.is_some() {
    match std::fs::canonicalize(&*dir_os) {
      Ok(real) => {
        let real = crate::link_resolver::strip_windows_verbatim(real.assert_utf8());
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
      Err(err) => {
        return Ok(DirPathsResult::Unreadable {
          gone: is_gone_error(&err, &dir_os),
        });
      }
    }
  } else {
    None
  };

  let read_dir = match std::fs::read_dir(&*dir_os) {
    Ok(rd) => rd,
    Err(err) if is_retryable_ebusy(&err) => return Err(err),
    Err(err) => {
      return Ok(DirPathsResult::Unreadable {
        gone: is_gone_error(&err, &dir_os),
      });
    }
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
  follow_watched_symlink_target_mtime: bool,
) -> Vec<ScannedEntry> {
  let mut entries = Vec::with_capacity(paths.len());
  for path in paths {
    let follow_target_mtime = follow_watched_symlink_target_mtime && watched_paths.contains(&path);
    if let Some(entry) = stat_scanned_entry(real_dir, path, follow_target_mtime) {
      entries.push(entry);
    }
  }
  entries
}
