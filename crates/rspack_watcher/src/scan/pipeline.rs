use std::{
  sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
  },
  time::{Duration, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath, InternedPathSet, Utf8PathBuf as PathBuf};
use tokio::sync::Notify;

use super::fs::{
  ContextLink, DirPathsResult, EBUSY_MAX_RETRIES, ScannedEntryKind, is_retryable_ebusy,
  read_single_directory_paths, resolve_context_link, stat_accepted_entries,
};
use crate::{
  graph::{
    DirId, EntryStatOutcome, FileLink, IgnoredEntryState, LiveStatFlags, PresentEntry, RealChain,
    ScanOutcome, ScannedItem, ScannedItemKind, SymlinkTarget,
  },
  ignored::IgnoredMatcher,
  link_resolver::strip_windows_verbatim,
  paths::os_dir_path,
  scan::ScanMode,
  time::metadata_mtime,
};

const ASYNC_IGNORED_CONCURRENCY: usize = 64;

#[derive(Clone)]
pub(crate) struct CancelSignal {
  closed: Arc<AtomicBool>,
  notify: Arc<Notify>,
}

impl CancelSignal {
  pub(crate) fn new() -> Self {
    Self {
      closed: Arc::new(AtomicBool::new(false)),
      notify: Arc::new(Notify::new()),
    }
  }

  pub(crate) fn cancel(&self) {
    self.closed.store(true, Ordering::Release);
    self.notify.notify_waiters();
  }

  pub(crate) fn is_cancelled(&self) -> bool {
    self.closed.load(Ordering::Acquire)
  }

  pub(crate) async fn cancelled(&self) {
    let notified = self.notify.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();
    if self.is_cancelled() {
      return;
    }
    notified.await;
  }
}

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

fn aborted_scan(dir_id: DirId, scan_id: u64, mode: ScanMode) -> ScanCompleted {
  ScanCompleted {
    dir_id,
    scan_id,
    mode,
    outcome: ScanOutcome::Aborted,
  }
}

async fn read_dir_with_retry(
  dir_path: InternedPath,
  follow_symlinks: bool,
  read_dir_mtime: bool,
  ancestry: Vec<PathBuf>,
  cancel: &CancelSignal,
) -> Option<DirPathsResult> {
  let mut attempt = 0u32;
  loop {
    if cancel.is_cancelled() {
      return None;
    }
    let dir_arg = dir_path.clone();
    let ancestry_arg = ancestry.clone();
    let res = crate::graph::run_blocking(move || {
      read_single_directory_paths(&dir_arg, follow_symlinks, read_dir_mtime, &ancestry_arg)
    });
    let res = tokio::select! {
      _ = cancel.cancelled() => return None,
      res = res => res,
    };
    match res {
      Some(Ok(paths)) => return Some(paths),
      Some(Err(err)) if is_retryable_ebusy(&err) && attempt < EBUSY_MAX_RETRIES => {
        attempt += 1;
        tokio::select! {
          _ = cancel.cancelled() => return None,
          _ = tokio::time::sleep(Duration::from_millis(50 * u64::from(attempt))) => {}
        }
      }
      Some(Err(_)) => return Some(DirPathsResult::Unreadable { gone: false }),
      None => return None,
    }
  }
}

async fn filter_ignored_paths(
  raw_paths: Vec<InternedPath>,
  watched_entries: &InternedPathSet,
  ignored: &Arc<IgnoredMatcher>,
  cancel: &CancelSignal,
) -> Option<Vec<InternedPath>> {
  if cancel.is_cancelled() {
    return None;
  }
  if ignored.is_none() {
    return Some(raw_paths);
  }
  if !ignored.is_async() {
    let mut accepted = Vec::with_capacity(raw_paths.len());
    for path in raw_paths {
      if cancel.is_cancelled() {
        return None;
      }
      if !watched_entries.contains(&path) && ignored.is_ignored(path.as_str()).await {
        continue;
      }
      accepted.push(path);
    }
    return Some(accepted);
  }

  let mut accepted_slots = vec![None; raw_paths.len()];
  let mut join_set = tokio::task::JoinSet::new();
  let mut iter = raw_paths.into_iter().enumerate();
  loop {
    while join_set.len() < ASYNC_IGNORED_CONCURRENCY
      && let Some((idx, path)) = iter.next()
    {
      if cancel.is_cancelled() {
        join_set.abort_all();
        return None;
      }
      if watched_entries.contains(&path) {
        accepted_slots[idx] = Some(path);
        continue;
      }
      let ignored = Arc::clone(ignored);
      join_set.spawn(async move {
        let keep = !ignored.is_ignored(path.as_str()).await;
        (idx, keep.then_some(path))
      });
    }
    let next = tokio::select! {
      _ = cancel.cancelled() => {
        join_set.abort_all();
        return None;
      }
      next = join_set.join_next() => next,
    };
    let Some(res) = next else {
      break;
    };
    if cancel.is_cancelled() {
      join_set.abort_all();
      return None;
    }
    match res {
      Ok((idx, maybe_path)) => accepted_slots[idx] = maybe_path,
      Err(err) => {
        tracing::warn!(
          target: "rspack_watcher::scan",
          "aborting directory scan after async ignored task failed: {err}"
        );
        join_set.abort_all();
        return None;
      }
    }
  }
  Some(accepted_slots.into_iter().flatten().collect())
}

pub(crate) async fn run_directory_scan(
  req: ScanRequest,
  ignored: Arc<IgnoredMatcher>,
  follow_symlinks: bool,
  is_polling: bool,
  cancel: CancelSignal,
) -> ScanCompleted {
  if cancel.is_cancelled() {
    return aborted_scan(req.dir_id, req.scan_id, req.mode);
  }
  let follow_links_here = follow_symlinks && req.nested_watching;
  let read_dir_mtime = req.mode.is_initial() && req.nested_watching;
  let ancestry = chain_to_bufs(req.real_chain.as_ref());

  let Some(dir_paths) = read_dir_with_retry(
    req.dir_path.clone(),
    follow_links_here,
    read_dir_mtime,
    ancestry,
    &cancel,
  )
  .await
  else {
    return aborted_scan(req.dir_id, req.scan_id, req.mode);
  };

  let (real_dir, dir_mtime, raw_paths) = match dir_paths {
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

  let Some(accepted_paths) =
    filter_ignored_paths(raw_paths, &req.watched_entries, &ignored, &cancel).await
  else {
    return aborted_scan(req.dir_id, req.scan_id, req.mode);
  };

  if cancel.is_cancelled() {
    return aborted_scan(req.dir_id, req.scan_id, req.mode);
  }

  let mut entries = if accepted_paths.is_empty() {
    Vec::new()
  } else {
    let real_dir_arg = real_dir.clone();
    let watched = req.watched_entries;
    let follow_watched_symlink_target_mtime = !follow_symlinks && !is_polling;
    let stat_task = crate::graph::run_blocking(move || {
      stat_accepted_entries(
        real_dir_arg.as_ref(),
        accepted_paths,
        &watched,
        follow_watched_symlink_target_mtime,
      )
    });
    let res = tokio::select! {
      _ = cancel.cancelled() => return aborted_scan(req.dir_id, req.scan_id, req.mode),
      res = stat_task => res,
    };
    let Some(entries) = res else {
      return aborted_scan(req.dir_id, req.scan_id, req.mode);
    };
    entries
  };

  if follow_links_here && !ignored.is_none() {
    for entry in &mut entries {
      if cancel.is_cancelled() {
        return aborted_scan(req.dir_id, req.scan_id, req.mode);
      }
      if let Some(FileLink::Resolved(target)) = &entry.link_target {
        let is_ignored = tokio::select! {
          _ = cancel.cancelled() => return aborted_scan(req.dir_id, req.scan_id, req.mode),
          is_ignored = ignored.is_ignored(target.as_str()) => is_ignored,
        };
        if is_ignored {
          entry.link_target = Some(FileLink::Ignored(target.clone()));
        }
      }
      if let Some(dir_real) = &entry.dir_link_real_path {
        let is_ignored = tokio::select! {
          _ = cancel.cancelled() => return aborted_scan(req.dir_id, req.scan_id, req.mode),
          is_ignored = ignored.is_ignored(dir_real.as_str()) => is_ignored,
        };
        if is_ignored {
          entry.dir_link_real_path = None;
          entry.kind = entry
            .symlink_mtime
            .map_or(ScannedEntryKind::Unreadable, |mtime| {
              ScannedEntryKind::File { mtime }
            });
        }
      }
    }
  }

  let items = entries
    .into_iter()
    .map(|entry| {
      let kind = match entry.kind {
        ScannedEntryKind::File { mtime } => ScannedItemKind::File {
          mtime,
          is_symlink: entry.is_symlink,
          file_link: entry.link_target,
        },
        ScannedEntryKind::Directory { birthtime, mtime } => ScannedItemKind::Directory {
          birthtime,
          mtime,
          dir_link_real_path: entry.dir_link_real_path,
        },
        ScannedEntryKind::Unreadable => ScannedItemKind::Unreadable,
      };
      ScannedItem {
        path: entry.path,
        kind,
      }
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
  follow_target_mtime: bool,
  follow_symlinks: bool,
  nested_watching: bool,
  ignored: Arc<IgnoredMatcher>,
  reply: impl FnOnce(EntryStatCompleted) + Send + 'static,
) {
  crate::graph::spawn_detached(async move {
    let entry_ignored =
      !flags.injected && !ignored.is_none() && ignored.is_ignored(entry_path.as_str()).await;
    let path_for_stat = entry_path.clone();
    let dir_for_stat = dir_path.clone();
    let mut outcome = crate::graph::run_blocking(move || {
      if entry_ignored {
        let os_path = os_dir_path(&path_for_stat);
        let state = match std::fs::symlink_metadata(&*os_path) {
          Ok(meta) => IgnoredEntryState::Present {
            is_dir: meta.is_dir()
              || (meta.file_type().is_symlink()
                && std::fs::metadata(&*os_path).is_ok_and(|m| m.is_dir())),
          },
          Err(_) => IgnoredEntryState::Missing {
            dir_missing: !os_dir_path(&dir_for_stat).is_dir(),
          },
        };
        EntryStatOutcome::Ignored(state)
      } else {
        stat_single_entry(
          &dir_for_stat,
          &path_for_stat,
          follow_target_mtime,
          follow_symlinks,
          nested_watching,
        )
      }
    })
    .await
    .unwrap_or_else(|| {
      if entry_ignored {
        EntryStatOutcome::Ignored(IgnoredEntryState::Missing { dir_missing: false })
      } else {
        EntryStatOutcome::Missing { dir_missing: false }
      }
    });

    if !entry_ignored
      && let EntryStatOutcome::Present(PresentEntry::Symlink { target, .. }) = &mut outcome
      && !ignored.is_none()
    {
      match target {
        SymlinkTarget::File(FileLink::Resolved(p)) => {
          if ignored.is_ignored(p.as_str()).await {
            *target = SymlinkTarget::File(FileLink::Ignored(p.clone()));
          }
        }
        SymlinkTarget::Directory(real_dir) => {
          if ignored.is_ignored(real_dir.as_str()).await {
            *target = SymlinkTarget::Unresolved;
          }
        }
        SymlinkTarget::File(FileLink::Ignored(_)) | SymlinkTarget::Unresolved => {}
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
  follow_target_mtime: bool,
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
        };
      }
    }
  };

  if meta.is_dir() {
    let birthtime = meta
      .created()
      .or_else(|_| meta.modified())
      .unwrap_or(UNIX_EPOCH);
    return EntryStatOutcome::Present(PresentEntry::Directory {
      mtime: metadata_mtime(&meta),
      birthtime,
    });
  }

  if meta.file_type().is_symlink() {
    let target = if follow_symlinks
      && nested_watching
      && let Ok(real_dir) = std::fs::canonicalize(os_dir_path(dir_path).as_ref())
    {
      let real_dir = strip_windows_verbatim(real_dir.assert_utf8());
      match resolve_context_link(&os_path, entry_path, real_dir.as_path()) {
        Some(ContextLink::File(link)) => SymlinkTarget::File(link),
        Some(ContextLink::Directory(real_target, _)) => SymlinkTarget::Directory(real_target),
        None => SymlinkTarget::Unresolved,
      }
    } else {
      SymlinkTarget::Unresolved
    };
    let mtime = if follow_target_mtime {
      std::fs::metadata(&*os_path)
        .ok()
        .and_then(|m| metadata_mtime(&m))
        .or_else(|| metadata_mtime(&meta))
    } else {
      metadata_mtime(&meta)
    };
    return EntryStatOutcome::Present(PresentEntry::Symlink { mtime, target });
  }

  EntryStatOutcome::Present(PresentEntry::File {
    mtime: metadata_mtime(&meta),
  })
}
