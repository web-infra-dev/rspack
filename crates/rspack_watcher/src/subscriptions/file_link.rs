use std::{io::ErrorKind, sync::Arc};

use rspack_paths::{InternedPath, Utf8Component};

use super::{
  AttachEvent, LogicalEntryKind, Resolution, SubscriptionDelta, SubscriptionState,
  update::{ActiveUpdateBatch, filter_targets},
};
use crate::{
  FsEvent, FsEventKind, directory_watcher::WatcherSubKind, ignored::IgnoredMatcher,
  link_resolver::LinkResolver, paths::LogicalPath,
};

pub(crate) struct FileLinkCandidate {
  logical: LogicalPath,
  old: Resolution,
}

pub(crate) enum FileLinkTarget {
  Present,
  Missing,
  Unreachable,
}

pub(crate) struct ResolvedFileLinkUpdate {
  logical: LogicalPath,
  new: Resolution,
  target_state: FileLinkTarget,
}

impl FileLinkTarget {
  fn classify(logical: &LogicalPath, resolved: &[InternedPath]) -> Option<Self> {
    let link = logical.as_path();
    let error = match link.metadata() {
      Ok(meta) => return meta.is_file().then_some(Self::Present),
      Err(err) => err.kind(),
    };
    let (target, hops) = resolved.split_first()?;
    if hops.is_empty() {
      // The last symlink can become a real directory before its files are generated.
      return (error == ErrorKind::NotFound && target == logical.as_interned())
        .then_some(Self::Missing);
    }
    match error {
      ErrorKind::NotADirectory => return Some(Self::Unreachable),
      ErrorKind::NotFound => {}
      _ => return None,
    }
    if cfg!(unix)
      && let Ok(raw) = link.read_link_utf8()
      && matches!(raw.as_str().rsplit('/').next(), Some("" | "." | ".."))
    {
      return Some(Self::Unreachable);
    }
    // A missing suffix can be watched, but normalization can also erase an unreachable `missing/..`.
    for hop in hops {
      let raw = hop.read_link_utf8().ok()?;
      let parent = hop.parent()?;
      if raw.ancestors().any(|prefix| {
        matches!(
          prefix.components().next_back(),
          Some(Utf8Component::ParentDir)
        ) && !parent.join(prefix).is_dir()
      }) {
        return Some(Self::Unreachable);
      }
    }
    Some(Self::Missing)
  }
}

pub(crate) fn collect_file_link_candidates(
  state: &SubscriptionState,
  path: &InternedPath,
  is_symlink: bool,
) -> Vec<FileLinkCandidate> {
  let files = state.manager.file_link_subscribers(path);
  let logical_map = state.lock_logical();
  let mut candidates = Vec::new();
  for logical in files {
    let Some(old) = logical_map.files.get(&logical) else {
      continue;
    };
    // A delayed create for the final file cannot change its own resolution.
    if !is_symlink
      && old
        .target(&logical)
        .is_some_and(|target| target.as_interned() == path)
    {
      continue;
    }
    candidates.push(FileLinkCandidate {
      logical,
      old: old.clone(),
    });
  }
  candidates
}

pub(crate) async fn resolve_file_link_candidates(
  candidates: Vec<FileLinkCandidate>,
  ignored: Arc<IgnoredMatcher>,
) -> Vec<ResolvedFileLinkUpdate> {
  let mut resolver = LinkResolver::default();
  let mut updates = Vec::new();
  for FileLinkCandidate { logical, old } in candidates {
    let logical_arg = logical.clone();
    let Ok((returned_resolver, resolved, target_state)) = tokio::task::spawn_blocking(move || {
      let resolved = resolver.resolve(logical_arg.as_interned());
      let state = FileLinkTarget::classify(&logical_arg, &resolved);
      (resolver, resolved, state)
    })
    .await
    else {
      break;
    };
    resolver = returned_resolver;
    let Some(target_state) = target_state else {
      continue;
    };
    let include_target = !matches!(target_state, FileLinkTarget::Unreachable);
    let new = filter_targets(&ignored, &logical, false, &resolved, include_target).await;
    if new.hops() != old.hops() || new.target(&logical) != old.target(&logical) {
      updates.push(ResolvedFileLinkUpdate {
        logical,
        new,
        target_state,
      });
    }
  }
  updates
}

pub(crate) fn apply_file_link_updates(
  state: &SubscriptionState,
  path: &InternedPath,
  updates: Vec<ResolvedFileLinkUpdate>,
) -> Option<SubscriptionDelta> {
  let mut batch = ActiveUpdateBatch::empty(rspack_util::time::current_time(), false);
  let mut changed = false;
  let mut dangling_links = Vec::new();
  for ResolvedFileLinkUpdate {
    logical,
    new,
    target_state,
  } in updates
  {
    let Some(old) = state.lock_logical().files.get(&logical).cloned() else {
      continue;
    };
    if !changed {
      state.reset();
      changed = true;
    }
    new.for_each_target(&logical, |target| {
      if old.contains_target(&logical, target) {
        return;
      }
      batch.attach_entry_target(
        state,
        target,
        WatcherSubKind::File,
        &logical,
        batch.start_ms(),
      );
      if matches!(target_state, FileLinkTarget::Missing) && new.target(&logical) == Some(target) {
        dangling_links.push((target.to_owned(), logical.clone()));
      }
    });
    old.for_each_target(&logical, |target| {
      if !new.contains_target(&logical, target) {
        // A restored directory drops out of the reverse index before event delivery.
        if target.as_interned() == path
          && matches!(target_state, FileLinkTarget::Present)
          && new.target(&logical).is_some()
        {
          batch.push_attach_event(AttachEvent {
            dep: logical.clone(),
            raw: FsEvent::new(logical.as_interned().clone(), FsEventKind::Change),
          });
        }
        batch.detach_entry_target(state, LogicalEntryKind::File, target.to_owned(), &logical);
      }
    });
    state.lock_logical().files.insert(logical, new);
  }
  if !changed {
    return None;
  }
  batch.prune_file_candidates(state);
  Some(batch.into_file_link_delta(dangling_links))
}
