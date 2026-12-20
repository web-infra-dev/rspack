use std::sync::Arc;

use rspack_paths::InternedPath;

use super::{ActorMsg, WeakActorTx};
use crate::{
  FsEvent, FsEventKind, USE_DIRECTORY_WATCHES, WatchPattern,
  analyzer::Analyzer,
  event_source::SharedEventSource,
  paths::{LogicalPath, TargetPathMap},
  subscriptions::{PendingResolveItems, SubscriptionState, WatchItemKind, resolve_watch_item},
  watcher_manager::DemoteCandidate,
};

#[inline(never)]
pub(super) fn map_scanned_events(
  scanned: Vec<FsEvent>,
  mut dangling_links: TargetPathMap<Vec<LogicalPath>>,
) -> Vec<(FsEvent, Vec<LogicalPath>)> {
  scanned
    .into_iter()
    .map(|ev| {
      let links = if ev.kind == FsEventKind::Remove {
        dangling_links.remove(&ev.path).unwrap_or_default()
      } else {
        Vec::new()
      };
      (ev, links)
    })
    .collect()
}

#[inline(never)]
pub(super) fn spawn_watch_resolver(
  batch_id: u64,
  pending: PendingResolveItems,
  state: &SubscriptionState,
  actor_tx: &WeakActorTx,
) -> tokio::task::JoinHandle<()> {
  let ignored = Arc::clone(&state.manager.ignored);
  let follow_symlinks = state.manager.follow_symlinks;
  let cancel = state.manager.cancel_signal();
  let tx = actor_tx.clone();
  crate::spawn_boxed(Box::pin(async move {
    let mut resolver = follow_symlinks.then(Default::default);
    for (kind, list) in [
      (WatchItemKind::File, pending.files),
      (WatchItemKind::Directory, pending.directories),
      (WatchItemKind::Missing, pending.missing),
    ] {
      for logical in list {
        if cancel.is_cancelled() {
          return;
        }
        if let Some(item) =
          resolve_watch_item(kind, logical, follow_symlinks, &ignored, &mut resolver).await
        {
          if cancel.is_cancelled() {
            return;
          }
          tx.send(ActorMsg::WatchItemReady {
            batch_id,
            item: Box::new(item),
          });
        }
      }
    }
    if !cancel.is_cancelled() {
      tx.send(ActorMsg::WatchBatchDone { batch_id });
    }
  }))
}

#[inline(never)]
pub(super) fn spawn_demote_probe(
  demotes: Vec<DemoteCandidate>,
  state: &SubscriptionState,
  actor_tx: &WeakActorTx,
) -> tokio::task::JoinHandle<()> {
  let manager = Arc::clone(&state.manager);
  let cancel = manager.cancel_signal();
  let tx = actor_tx.clone();
  crate::spawn_boxed(Box::pin(async move {
    let mut outcomes = Vec::with_capacity(demotes.len());
    for candidate in demotes {
      if cancel.is_cancelled() {
        return;
      }
      outcomes.push(manager.probe_demote_candidate(candidate).await);
    }
    if !cancel.is_cancelled() {
      tx.send(ActorMsg::PruneDemoteDone { outcomes });
    }
  }))
}

fn merge_watch_patterns(
  explicit: Vec<WatchPattern>,
  nested_dirs: Vec<InternedPath>,
) -> impl Iterator<Item = WatchPattern> {
  explicit
    .into_iter()
    .chain(nested_dirs.into_iter().map(|path| WatchPattern {
      path,
      mode: notify::RecursiveMode::NonRecursive,
    }))
}

#[inline(never)]
pub(super) fn sync_event_source<A: Analyzer>(
  state: &SubscriptionState,
  analyzer: &A,
  event_source: Option<&SharedEventSource>,
) -> rspack_error::Result<()> {
  let Some(event_source) = event_source else {
    return Ok(());
  };
  let explicit_patterns = analyzer.analyze(state.view());
  let watch_result = {
    let mut guard = event_source.lock().expect("lock event source");
    let nested_dirs = if USE_DIRECTORY_WATCHES {
      state.manager.active_nested_directories()
    } else {
      Vec::new()
    };
    let mut watch_patterns = merge_watch_patterns(explicit_patterns, nested_dirs);
    let external = if state.manager.follow_symlinks {
      state.manager.links.watch_dirs()
    } else {
      Default::default()
    };
    guard.sync_patterns(&mut watch_patterns, &external)
  };
  if let Err(error) = watch_result {
    analyzer.invalidate_all();
    return Err(error);
  }
  Ok(())
}
