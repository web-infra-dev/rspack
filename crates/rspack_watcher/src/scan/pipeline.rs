use std::{
  sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
  },
  time::{Duration, SystemTime, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath, InternedPathSet, Utf8PathBuf as PathBuf};
#[cfg(feature = "testing")]
use tokio::sync::Notify;

use super::{
  ScanAncestry,
  fs::{
    ContextLink, DirPathsResult, EBUSY_MAX_RETRIES, ScannedEntry, is_retryable_ebusy,
    read_single_directory_paths, resolve_context_link, stat_accepted_entries,
  },
  state::ScanMode,
};
use crate::{
  ignored::IgnoredMatcher,
  link_resolver::{FileLink, strip_windows_verbatim},
  paths::os_dir_path,
  time::metadata_mtime,
};

const ASYNC_IGNORED_CONCURRENCY: usize = 64;

#[derive(Clone)]
pub(crate) struct CancelSignal {
  closed: Arc<AtomicBool>,
  #[cfg(feature = "testing")]
  notify: Arc<Notify>,
}

impl CancelSignal {
  pub(crate) fn new(
    closed: Arc<AtomicBool>,
    #[cfg(feature = "testing")] notify: Arc<Notify>,
  ) -> Self {
    Self {
      closed,
      #[cfg(feature = "testing")]
      notify,
    }
  }

  pub(crate) fn is_cancelled(&self) -> bool {
    self.closed.load(Ordering::Acquire)
  }

  #[cfg(feature = "testing")]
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
  pub(crate) dir: InternedPath,
  pub(crate) scan_id: u64,
  pub(crate) mode: ScanMode,
  pub(crate) nested_watching: bool,
  pub(crate) watched_paths: InternedPathSet,
  pub(crate) ancestry: ScanAncestry,
}

pub(crate) enum ScanOutcome {
  Aborted,
  Unreadable {
    gone: bool,
  },
  Entries {
    real_dir: Option<PathBuf>,
    dir_mtime: Option<SystemTime>,
    entries: Vec<ScannedEntry>,
  },
}

pub(crate) struct ScanCompleted {
  pub(crate) dir: InternedPath,
  pub(crate) scan_id: u64,
  pub(crate) mode: ScanMode,
  pub(crate) ancestry: ScanAncestry,
  pub(crate) outcome: ScanOutcome,
}

pub(crate) struct EntryStatRequest {
  pub(crate) dir_path: Option<InternedPath>,
  pub(crate) entry_path: InternedPath,
  pub(crate) is_watched_entry: bool,
  pub(crate) follow_symlinks: bool,
  pub(crate) resolve_context_file_link: bool,
}

pub(crate) enum EntryStatOutcome {
  Aborted,
  Missing {
    missing_ancestors: Vec<InternedPath>,
  },
  Present {
    is_dir: bool,
    is_symlink: bool,
    effective_dir: bool,
    mtime: Option<SystemTime>,
    birthtime: SystemTime,
    file_link: Option<FileLink>,
  },
}

pub(crate) struct EventStatRequest {
  pub(crate) event_id: u64,
  pub(crate) event_kind: crate::FsEventKind,
  pub(crate) is_scan: bool,
  pub(crate) check_primary_ignored: bool,
  pub(crate) check_ignored_file_parent: bool,
  pub(crate) stat_primary: bool,
  pub(crate) primary_stat: EntryStatRequest,
  pub(crate) context_aliases: Vec<EntryStatRequest>,
  pub(crate) extra_stat: Option<EntryStatRequest>,
}

pub(crate) struct LinkedAliasStat {
  pub(crate) alias: InternedPath,
  pub(crate) outcome: EntryStatOutcome,
}

pub(crate) enum EventStatOutcome {
  Ignored {
    is_dir: bool,
  },
  Evaluated {
    primary: Option<EntryStatOutcome>,
    alias_mtime: Option<Option<SystemTime>>,
    aliases: Vec<LinkedAliasStat>,
    extra: Option<EntryStatOutcome>,
  },
}

pub(crate) struct EventStatCompleted {
  pub(crate) event_id: u64,
  pub(crate) outcome: EventStatOutcome,
}

#[inline(never)]
async fn read_dir_with_retry(
  dir: InternedPath,
  follow_symlinks: bool,
  read_dir_mtime: bool,
  ancestry: ScanAncestry,
  cancel: &CancelSignal,
) -> Option<DirPathsResult> {
  let mut attempt = 0u32;
  loop {
    if cancel.is_cancelled() {
      return None;
    }
    let dir_arg = dir.clone();
    let ancestry_arg = ancestry.clone();
    let res = tokio::task::spawn_blocking(move || {
      read_single_directory_paths(
        &dir_arg,
        follow_symlinks,
        read_dir_mtime,
        ancestry_arg.as_slice(),
      )
    })
    .await;
    match res {
      Ok(Ok(paths)) => return Some(paths),
      Ok(Err(err)) if is_retryable_ebusy(&err) && attempt < EBUSY_MAX_RETRIES => {
        if cancel.is_cancelled() {
          return None;
        }
        attempt += 1;
        tokio::time::sleep(Duration::from_millis(50 * u64::from(attempt))).await;
      }
      Ok(Err(_)) => return Some(DirPathsResult::Unreadable { gone: false }),
      Err(_) => return None,
    }
  }
}

#[inline(never)]
async fn filter_ignored_paths(
  raw_paths: Vec<InternedPath>,
  watched_paths: &InternedPathSet,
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
      if !watched_paths.contains(&path) && ignored.is_ignored(path.as_str()).await {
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
      if watched_paths.contains(&path) {
        accepted_slots[idx] = Some(path);
        continue;
      }
      let ignored = Arc::clone(ignored);
      join_set.spawn(async move {
        let keep = !ignored.is_ignored(path.as_str()).await;
        (idx, keep.then_some(path))
      });
    }
    let Some(res) = join_set.join_next().await else {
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

fn completed_scan(req: ScanRequest, outcome: ScanOutcome) -> ScanCompleted {
  ScanCompleted {
    dir: req.dir,
    scan_id: req.scan_id,
    mode: req.mode,
    ancestry: req.ancestry,
    outcome,
  }
}

#[inline(never)]
pub(crate) async fn run_directory_scan(
  req: ScanRequest,
  ignored: Arc<IgnoredMatcher>,
  follow_symlinks: bool,
  cancel: CancelSignal,
) -> ScanCompleted {
  if cancel.is_cancelled() {
    return completed_scan(req, ScanOutcome::Aborted);
  }
  let follow_links_here = follow_symlinks && req.nested_watching;
  let read_dir_mtime = req.mode.is_initial() && req.nested_watching;

  let Some(dir_paths) = read_dir_with_retry(
    req.dir.clone(),
    follow_links_here,
    read_dir_mtime,
    req.ancestry.clone(),
    &cancel,
  )
  .await
  else {
    return completed_scan(req, ScanOutcome::Aborted);
  };

  let (real_dir, dir_mtime, raw_paths) = match dir_paths {
    DirPathsResult::Unreadable { gone } => {
      return completed_scan(req, ScanOutcome::Unreadable { gone });
    }
    DirPathsResult::Paths {
      real_dir,
      dir_mtime,
      paths,
    } => (real_dir, dir_mtime, paths),
  };

  let Some(accepted_paths) =
    filter_ignored_paths(raw_paths, &req.watched_paths, &ignored, &cancel).await
  else {
    return completed_scan(req, ScanOutcome::Aborted);
  };

  if cancel.is_cancelled() {
    return completed_scan(req, ScanOutcome::Aborted);
  }

  let mut entries = if accepted_paths.is_empty() {
    Vec::new()
  } else {
    let real_dir_arg = real_dir.clone();
    let watched = req.watched_paths.clone();
    let Ok(entries) = tokio::task::spawn_blocking(move || {
      stat_accepted_entries(
        real_dir_arg.as_ref(),
        accepted_paths,
        &watched,
        follow_symlinks,
      )
    })
    .await
    else {
      return completed_scan(req, ScanOutcome::Aborted);
    };
    entries
  };

  // Keep the logical entry in the snapshot even when its target is ignored.
  if follow_links_here && !ignored.is_none() {
    for entry in &mut entries {
      if cancel.is_cancelled() {
        return completed_scan(req, ScanOutcome::Aborted);
      }
      if let Some(link) = &mut entry.link_target {
        link.apply_ignored(&ignored).await;
      }
    }
  }

  completed_scan(
    req,
    ScanOutcome::Entries {
      real_dir,
      dir_mtime,
      entries,
    },
  )
}

#[inline(never)]
async fn stat_entry(req: EntryStatRequest, ignored: &IgnoredMatcher) -> EntryStatOutcome {
  let Ok(mut outcome) = tokio::task::spawn_blocking(move || stat_single_entry(req)).await else {
    tracing::warn!(
      target: "rspack_watcher::scan",
      "aborting live entry stat after blocking task failed"
    );
    return EntryStatOutcome::Aborted;
  };

  if let EntryStatOutcome::Present {
    file_link: Some(link),
    ..
  } = &mut outcome
    && !ignored.is_none()
  {
    link.apply_ignored(ignored).await;
  }

  outcome
}

#[inline(never)]
pub(crate) fn spawn_injected_resolve_job(
  path: InternedPath,
  follow_symlinks: bool,
  ignored: Arc<IgnoredMatcher>,
  cancel: CancelSignal,
  on_complete: impl FnOnce(bool, Option<InternedPath>) + Send + 'static,
) -> tokio::task::JoinHandle<()> {
  tokio::spawn(async move {
    if cancel.is_cancelled() {
      return;
    }
    if !ignored.is_none() && ignored.is_ignored(path.as_str()).await {
      if !cancel.is_cancelled() {
        on_complete(true, None);
      }
      return;
    }
    if !follow_symlinks {
      if !cancel.is_cancelled() {
        on_complete(false, None);
      }
      return;
    }
    let resolve_path = path.clone();
    let Ok(resolved) = tokio::task::spawn_blocking(move || {
      crate::link_resolver::LinkResolver::default().resolve(&resolve_path)
    })
    .await
    else {
      return;
    };
    let physical = resolved.first().cloned();
    let accepted = match physical {
      Some(phys) if phys != path => {
        if !ignored.is_none() && ignored.is_ignored(phys.as_str()).await {
          None
        } else {
          Some(phys)
        }
      }
      _ => None,
    };
    if !cancel.is_cancelled() {
      on_complete(false, accepted);
    }
  })
}

#[inline(never)]
pub(crate) fn spawn_entry_stat_job(
  req: EventStatRequest,
  ignored: Arc<IgnoredMatcher>,
  cancel: CancelSignal,
  on_complete: impl FnOnce(EventStatCompleted) + Send + 'static,
) -> tokio::task::JoinHandle<()> {
  tokio::spawn(async move {
    if cancel.is_cancelled() {
      return;
    }
    let entry_path = req.primary_stat.entry_path.clone();
    if req.check_primary_ignored
      && !ignored.is_none()
      && ignored.is_ignored(entry_path.as_str()).await
    {
      let is_dir = if req.check_ignored_file_parent {
        let dir_check = entry_path.clone();
        tokio::task::spawn_blocking(move || os_dir_path(&dir_check).is_dir())
          .await
          .unwrap_or(false)
      } else {
        false
      };
      if !cancel.is_cancelled() {
        on_complete(EventStatCompleted {
          event_id: req.event_id,
          outcome: EventStatOutcome::Ignored { is_dir },
        });
      }
      return;
    }

    let mut primary = if req.stat_primary {
      Some(stat_entry(req.primary_stat, &ignored).await)
    } else {
      None
    };

    if matches!(primary, Some(EntryStatOutcome::Missing { .. }))
      && req.is_scan
      && req.event_kind != crate::FsEventKind::Remove
      && !ignored.is_none()
      && ignored.is_ignored(entry_path.as_str()).await
    {
      primary = Some(EntryStatOutcome::Aborted);
    }

    let mut alias_mtime = None;
    let mut aliases = Vec::new();
    if !req.context_aliases.is_empty() && !cancel.is_cancelled() {
      let path_for_meta = entry_path.clone();
      let meta_result =
        tokio::task::spawn_blocking(move || match os_dir_path(&path_for_meta).metadata() {
          Ok(meta) => metadata_mtime(&meta).map(Some),
          Err(err) if err.kind() == std::io::ErrorKind::NotFound => Some(None),
          Err(_) => None,
        })
        .await
        .ok()
        .flatten();
      if let Some(mtime) = meta_result {
        alias_mtime = Some(mtime);
        for alias_req in req.context_aliases {
          if cancel.is_cancelled() {
            return;
          }
          let alias_path = alias_req.entry_path.clone();
          if !ignored.is_none() && ignored.is_ignored(alias_path.as_str()).await {
            continue;
          }
          let outcome = stat_entry(alias_req, &ignored).await;
          aliases.push(LinkedAliasStat {
            alias: alias_path,
            outcome,
          });
        }
      }
    }

    let extra = if let Some(extra_req) = req.extra_stat {
      if cancel.is_cancelled() {
        return;
      }
      Some(stat_entry(extra_req, &ignored).await)
    } else {
      None
    };

    if !cancel.is_cancelled() {
      on_complete(EventStatCompleted {
        event_id: req.event_id,
        outcome: EventStatOutcome::Evaluated {
          primary,
          alias_mtime,
          aliases,
          extra,
        },
      });
    }
  })
}

fn stat_single_entry(req: EntryStatRequest) -> EntryStatOutcome {
  let os_path = os_dir_path(&req.entry_path);
  let mut attempt = 0u32;
  let meta = loop {
    match std::fs::symlink_metadata(&*os_path) {
      Ok(meta) => break meta,
      Err(err) if is_retryable_ebusy(&err) && attempt < EBUSY_MAX_RETRIES => {
        attempt += 1;
        std::thread::sleep(Duration::from_millis(50 * u64::from(attempt)));
      }
      Err(_) => {
        let mut missing_ancestors = Vec::new();
        for ancestor_path in req.entry_path.ancestors().skip(1) {
          let ancestor = crate::paths::normalize_dir_path(&InternedPath::from(ancestor_path));
          if os_dir_path(&ancestor).exists() {
            break;
          }
          missing_ancestors.push(ancestor);
        }
        return EntryStatOutcome::Missing { missing_ancestors };
      }
    }
  };

  let is_symlink = meta.file_type().is_symlink();
  let is_dir = meta.is_dir();
  let effective_dir = is_dir || (is_symlink && os_path.is_dir());
  let birthtime = if is_dir {
    meta
      .created()
      .or_else(|_| meta.modified())
      .unwrap_or(UNIX_EPOCH)
  } else {
    UNIX_EPOCH
  };

  let file_link = if req.resolve_context_file_link
    && is_symlink
    && let Some(dir_path) = req.dir_path.as_ref()
    && let Some(real_dir) = std::fs::canonicalize(os_dir_path(dir_path).as_ref())
      .ok()
      .map(|r| strip_windows_verbatim(r.assert_utf8()))
      .or_else(|| Some(dir_path.as_path().to_path_buf()))
    && let Some(ContextLink::File(link)) =
      resolve_context_link(&os_path, &req.entry_path, real_dir.as_path())
  {
    Some(link)
  } else {
    None
  };

  let mtime = if !req.follow_symlinks && !is_dir && is_symlink && req.is_watched_entry {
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
  }
}
