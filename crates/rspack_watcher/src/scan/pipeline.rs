use std::{
  sync::Arc,
  time::{Duration, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath, InternedPathSet, Utf8PathBuf as PathBuf};

use super::fs::{
  DirPathsResult, EBUSY_MAX_RETRIES, ScannedEntryKind, is_retryable_ebusy,
  read_single_directory_paths, resolve_context_link, stat_accepted_entries,
};
use crate::{
  graph::{DirId, EntryStatOutcome, FileLink, LiveStatFlags, RealChain, ScanOutcome, ScannedItem},
  ignored::IgnoredMatcher,
  link_resolver::strip_windows_verbatim,
  paths::os_dir_path,
  scan::{fs::ContextLink, state::ScanMode},
  time::metadata_mtime,
};

pub(crate) struct ScanRequest {
  pub(crate) dir_id: DirId,
  pub(crate) dir_path: InternedPath,
  pub(crate) scan_id: u64,
  pub(crate) mode: ScanMode,
  pub(crate) nested_watching: bool,
  pub(crate) watched_entries: InternedPathSet,
  pub(crate) real_chain: Option<RealChain>,
}

pub(crate) struct ScanCompleted {
  pub(crate) dir_id: DirId,
  pub(crate) scan_id: u64,
  pub(crate) mode: ScanMode,
  pub(crate) outcome: ScanOutcome,
}

pub(crate) struct EntryStatCompleted {
  pub(crate) dir_id: DirId,
  pub(crate) entry_path: InternedPath,
  pub(crate) flags: LiveStatFlags,
  pub(crate) outcome: EntryStatOutcome,
}

fn chain_to_bufs(chain: Option<&RealChain>) -> Vec<PathBuf> {
  chain.map_or_default(|items| items.iter().map(|p| p.as_path().to_path_buf()).collect())
}

async fn read_dir_with_retry(
  dir_path: InternedPath,
  follow_symlinks: bool,
  read_dir_mtime: bool,
  ancestry: Vec<PathBuf>,
) -> DirPathsResult {
  let mut attempt = 0u32;
  loop {
    let dir_arg = dir_path.clone();
    let ancestry_arg = ancestry.clone();
    let res = tokio::task::spawn_blocking(move || {
      read_single_directory_paths(&dir_arg, follow_symlinks, read_dir_mtime, &ancestry_arg)
    })
    .await;
    match res {
      Ok(Ok(paths)) => return paths,
      Ok(Err(err)) if is_retryable_ebusy(&err) && attempt < EBUSY_MAX_RETRIES => {
        attempt += 1;
        tokio::time::sleep(Duration::from_millis(50 * u64::from(attempt))).await;
      }
      Ok(Err(_)) | Err(_) => return DirPathsResult::Unreadable { gone: false },
    }
  }
}

pub(crate) async fn run_directory_scan(
  req: ScanRequest,
  ignored: Arc<IgnoredMatcher>,
  follow_symlinks: bool,
) -> ScanCompleted {
  let follow_links_here = follow_symlinks && req.nested_watching;
  let read_dir_mtime = req.mode.is_initial() && req.nested_watching;
  let ancestry = chain_to_bufs(req.real_chain.as_ref());

  let (real_dir, dir_mtime, raw_paths) = match read_dir_with_retry(
    req.dir_path.clone(),
    follow_links_here,
    read_dir_mtime,
    ancestry,
  )
  .await
  {
    DirPathsResult::Unreadable { gone } => {
      return ScanCompleted {
        dir_id: req.dir_id,
        scan_id: req.scan_id,
        mode: req.mode,
        outcome: ScanOutcome::Unreadable { gone },
      };
    }
    DirPathsResult::Paths {
      real_dir,
      dir_mtime,
      paths,
    } => (real_dir, dir_mtime, paths),
  };

  let accepted_paths = if ignored.is_none() {
    raw_paths
  } else if ignored.is_async() {
    let mut accepted_slots = vec![None; raw_paths.len()];
    let mut join_set = tokio::task::JoinSet::new();
    let mut iter = raw_paths.into_iter().enumerate();
    let spawn_check = |join_set: &mut tokio::task::JoinSet<(usize, Option<InternedPath>)>,
                       idx: usize,
                       path: InternedPath| {
      let ignored = Arc::clone(&ignored);
      join_set.spawn(async move {
        let keep = !ignored.is_ignored(path.as_str()).await;
        (idx, keep.then_some(path))
      });
    };
    for (idx, path) in iter.by_ref() {
      if req.watched_entries.contains(&path) {
        accepted_slots[idx] = Some(path);
        continue;
      }
      spawn_check(&mut join_set, idx, path);
      if join_set.len() >= 64 {
        break;
      }
    }
    while let Some(res) = join_set.join_next().await {
      if let Ok((idx, maybe_path)) = res {
        accepted_slots[idx] = maybe_path;
      }
      while join_set.len() < 64 {
        let Some((idx, path)) = iter.next() else {
          break;
        };
        if req.watched_entries.contains(&path) {
          accepted_slots[idx] = Some(path);
          continue;
        }
        spawn_check(&mut join_set, idx, path);
      }
    }
    accepted_slots.into_iter().flatten().collect()
  } else {
    let mut accepted = Vec::with_capacity(raw_paths.len());
    for path in raw_paths {
      if !req.watched_entries.contains(&path) && ignored.is_ignored(path.as_str()).await {
        continue;
      }
      accepted.push(path);
    }
    accepted
  };

  let mut entries = if accepted_paths.is_empty() {
    Vec::new()
  } else {
    let real_dir_arg = real_dir.clone();
    let watched = req.watched_entries;
    tokio::task::spawn_blocking(move || {
      stat_accepted_entries(
        real_dir_arg.as_ref(),
        accepted_paths,
        &watched,
        follow_symlinks,
      )
    })
    .await
    .unwrap_or_default()
  };

  if follow_links_here && !ignored.is_none() {
    for entry in &mut entries {
      if let Some(FileLink::Resolved(target)) = &entry.link_target
        && ignored.is_ignored(target.as_str()).await
      {
        entry.link_target = Some(FileLink::Ignored(target.clone()));
      }
      if let Some(dir_real) = &entry.dir_link_real_path
        && ignored.is_ignored(dir_real.as_str()).await
      {
        entry.dir_link_real_path = None;
      }
    }
  }

  let items = entries
    .into_iter()
    .map(|entry| match entry.kind {
      ScannedEntryKind::File { mtime } => ScannedItem {
        path: entry.path,
        is_dir: false,
        is_symlink: entry.is_symlink,
        mtime: Some(mtime),
        birthtime: UNIX_EPOCH,
        file_link: entry.link_target,
        dir_link_real_path: None,
      },
      ScannedEntryKind::Directory { birthtime, mtime } => ScannedItem {
        path: entry.path,
        is_dir: true,
        is_symlink: entry.is_symlink,
        mtime,
        birthtime,
        file_link: None,
        dir_link_real_path: entry.dir_link_real_path,
      },
    })
    .collect();

  ScanCompleted {
    dir_id: req.dir_id,
    scan_id: req.scan_id,
    mode: req.mode,
    outcome: ScanOutcome::Entries {
      dir_mtime,
      entries: items,
    },
  }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_entry_stat_job(
  dir_id: DirId,
  dir_path: InternedPath,
  entry_path: InternedPath,
  flags: LiveStatFlags,
  is_watched_entry: bool,
  follow_symlinks: bool,
  nested_watching: bool,
  ignored: Arc<IgnoredMatcher>,
  reply: impl FnOnce(EntryStatCompleted) + Send + 'static,
) {
  tokio::spawn(async move {
    let entry_ignored =
      !flags.injected && !ignored.is_none() && ignored.is_ignored(entry_path.as_str()).await;
    if entry_ignored {
      let path_for_stat = entry_path.clone();
      let dir_for_stat = dir_path.clone();
      let outcome = tokio::task::spawn_blocking(move || {
        let os_path = os_dir_path(&path_for_stat);
        match std::fs::symlink_metadata(&*os_path) {
          Ok(meta) => EntryStatOutcome::Present {
            is_dir: meta.is_dir(),
            is_symlink: meta.file_type().is_symlink(),
            effective_dir: meta.is_dir(),
            mtime: metadata_mtime(&meta),
            birthtime: UNIX_EPOCH,
            file_link: None,
            dir_link_real_path: None,
            ignored: true,
          },
          Err(_) => EntryStatOutcome::Missing {
            dir_missing: !os_dir_path(&dir_for_stat).is_dir(),
            ignored: true,
          },
        }
      })
      .await
      .unwrap_or(EntryStatOutcome::Missing {
        dir_missing: false,
        ignored: true,
      });
      reply(EntryStatCompleted {
        dir_id,
        entry_path,
        flags,
        outcome,
      });
      return;
    }

    let path_for_stat = entry_path.clone();
    let dir_for_stat = dir_path.clone();
    let mut outcome = tokio::task::spawn_blocking(move || {
      stat_single_entry(
        &dir_for_stat,
        &path_for_stat,
        is_watched_entry,
        follow_symlinks,
        nested_watching,
      )
    })
    .await
    .unwrap_or(EntryStatOutcome::Missing {
      dir_missing: false,
      ignored: false,
    });

    if let EntryStatOutcome::Present {
      file_link,
      dir_link_real_path,
      ..
    } = &mut outcome
      && !ignored.is_none()
    {
      if let Some(FileLink::Resolved(target)) = file_link
        && ignored.is_ignored(target.as_str()).await
      {
        *file_link = Some(FileLink::Ignored(target.clone()));
      }
      if let Some(real_dir) = dir_link_real_path
        && ignored.is_ignored(real_dir.as_str()).await
      {
        *dir_link_real_path = None;
      }
    }

    reply(EntryStatCompleted {
      dir_id,
      entry_path,
      flags,
      outcome,
    });
  });
}

fn stat_single_entry(
  dir_path: &InternedPath,
  entry_path: &InternedPath,
  is_watched_entry: bool,
  follow_symlinks: bool,
  nested_watching: bool,
) -> EntryStatOutcome {
  let os_path = os_dir_path(entry_path);
  let mut attempt = 0u32;
  let meta = loop {
    match std::fs::symlink_metadata(&*os_path) {
      Ok(meta) => break meta,
      Err(err) if is_retryable_ebusy(&err) && attempt < EBUSY_MAX_RETRIES => {
        attempt += 1;
        std::thread::sleep(Duration::from_millis(50 * u64::from(attempt)));
      }
      Err(_) => {
        return EntryStatOutcome::Missing {
          dir_missing: !os_dir_path(dir_path).is_dir(),
          ignored: false,
        };
      }
    }
  };

  let is_symlink = meta.file_type().is_symlink();
  let is_dir = meta.is_dir();
  let effective_dir = is_dir;
  let birthtime = if effective_dir {
    meta
      .created()
      .or_else(|_| meta.modified())
      .unwrap_or(UNIX_EPOCH)
  } else {
    UNIX_EPOCH
  };

  let mut file_link = None;
  let mut dir_link_real_path = None;
  if follow_symlinks
    && nested_watching
    && is_symlink
    && let Ok(real_dir) = std::fs::canonicalize(os_dir_path(dir_path).as_ref())
  {
    let real_dir = strip_windows_verbatim(real_dir.assert_utf8());
    match resolve_context_link(&os_path, entry_path, real_dir.as_path()) {
      Some(ContextLink::File(link)) => file_link = Some(link),
      Some(ContextLink::Directory(real_target, _)) => dir_link_real_path = Some(real_target),
      None => {}
    }
  }

  let mtime = if !follow_symlinks && !is_dir && is_symlink && is_watched_entry {
    std::fs::metadata(&*os_path)
      .ok()
      .and_then(|m| metadata_mtime(&m))
      .or_else(|| metadata_mtime(&meta))
  } else {
    metadata_mtime(&meta)
  };

  EntryStatOutcome::Present {
    is_dir,
    is_symlink,
    effective_dir,
    mtime,
    birthtime,
    file_link,
    dir_link_real_path,
    ignored: false,
  }
}
