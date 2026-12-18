use std::time::{Duration, SystemTime};

use rspack_paths::{InternedPath, InternedPathSet, Utf8PathBuf as PathBuf};

use super::{
  ScanAncestry,
  fs::{
    DirPathsResult, EBUSY_MAX_RETRIES, ScannedEntry, is_retryable_ebusy,
    read_single_directory_paths, stat_accepted_entries,
  },
};
use crate::ignored::IgnoredMatcher;

pub(super) struct ScanRequest {
  pub(super) initial: bool,
  pub(super) nested_watching: bool,
  pub(super) follow_symlinks: bool,
  pub(super) watched_paths: InternedPathSet,
}

pub(super) struct DirectorySnapshot {
  pub(super) real_dir: Option<PathBuf>,
  pub(super) dir_mtime: Option<SystemTime>,
  pub(super) entries: Vec<ScannedEntry>,
}

pub(super) enum ScanInterrupt {
  Unreadable,
  Restart,
  Stop,
}

impl ScanRequest {
  /// Read a directory without holding a watcher lock across filesystem work or JS callbacks.
  pub(super) async fn read(
    self,
    dir: &InternedPath,
    ancestry: &ScanAncestry,
    ignored: &IgnoredMatcher,
    is_closed: impl Fn() -> bool,
    check_current: impl Fn() -> Result<(), ScanInterrupt>,
  ) -> Result<DirectorySnapshot, ScanInterrupt> {
    let follow_links_here = self.follow_symlinks && self.nested_watching;
    let read_dir_mtime = self.initial && self.nested_watching;
    let paths =
      read_dir_paths_with_retry(is_closed, dir, follow_links_here, read_dir_mtime, ancestry)
        .await
        .ok_or(ScanInterrupt::Stop)?;
    let DirPathsResult::Paths {
      real_dir,
      dir_mtime,
      paths,
    } = paths
    else {
      return Err(ScanInterrupt::Unreadable);
    };

    let accepted = if ignored.is_none() {
      paths
    } else {
      let mut accepted = Vec::with_capacity(paths.len());
      for path in paths {
        if !self.watched_paths.contains(&path) {
          if ignored.is_async() {
            check_current()?;
          }
          if ignored.is_ignored(path.as_str()).await {
            continue;
          }
        }
        accepted.push(path);
      }
      accepted
    };
    check_current()?;

    let mut entries = if accepted.is_empty() {
      Vec::new()
    } else {
      let real_dir = real_dir.clone();
      tokio::task::spawn_blocking(move || {
        stat_accepted_entries(
          real_dir.as_ref(),
          accepted,
          &self.watched_paths,
          self.follow_symlinks,
        )
      })
      .await
      .unwrap_or_default()
    };

    // Keep the logical entry in the snapshot even when its target is ignored.
    if follow_links_here && !ignored.is_none() {
      for entry in &mut entries {
        if let Some(link) = &mut entry.link_target {
          link.apply_ignored(ignored).await;
          if ignored.is_async() {
            check_current()?;
          }
        }
      }
    }

    Ok(DirectorySnapshot {
      real_dir,
      dir_mtime,
      entries,
    })
  }
}

async fn read_dir_paths_with_retry(
  is_closed: impl Fn() -> bool,
  norm: &InternedPath,
  follow_symlinks: bool,
  read_dir_mtime: bool,
  ancestry: &ScanAncestry,
) -> Option<DirPathsResult> {
  let mut attempt = 0u32;

  loop {
    if is_closed() {
      return None;
    }

    let dir_arg = norm.clone();
    let ancestry_arg = ancestry.clone();
    let blocking_res = tokio::task::spawn_blocking(move || {
      read_single_directory_paths(
        &dir_arg,
        follow_symlinks,
        read_dir_mtime,
        ancestry_arg.as_slice(),
      )
    })
    .await;

    match blocking_res {
      Ok(Ok(result)) => return Some(result),
      Ok(Err(err)) if is_retryable_ebusy(&err) && attempt < EBUSY_MAX_RETRIES => {
        attempt += 1;
        tokio::time::sleep(Duration::from_millis(50 * u64::from(attempt))).await;
      }
      Ok(Err(_)) | Err(_) => return Some(DirPathsResult::Unreadable),
    }
  }
}
