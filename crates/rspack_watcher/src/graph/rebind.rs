use std::{io::ErrorKind, sync::Arc};

use rspack_paths::{InternedPath, InternedPathSet};
use rspack_util::time::current_time;
use smallvec::SmallVec;

use super::{
  dir_node::DirNode,
  engine::WatcherEngine,
  messages::EngineMsg,
  types::{ExternalEntryKind, LogicalKind, LogicalSub, ResolvedTargets, SubConsumer, SubId},
};
use crate::{
  FsEvent, FsEventKind, IgnoredMatcher, RawEvent, RawEventKind, ResolvedEvents,
  link_resolver::{LinkResolver, ResolvedLink},
  paths::{LogicalPath, normalize_dir_path, os_dir_path},
  time::probe_directory,
};

pub(crate) fn is_link_target_unreachable(
  logical: &LogicalPath,
  resolved: &ResolvedLink,
  is_dir: bool,
) -> bool {
  let Err(err) = logical.as_path().metadata() else {
    return false;
  };
  let Some((_, hops)) = resolved.paths.split_first() else {
    return false;
  };
  if hops.is_empty() {
    return false;
  }
  match err.kind() {
    ErrorKind::NotADirectory | ErrorKind::NotFound => {
      (cfg!(unix) && !is_dir && resolved.requires_dir) || resolved.broken_parent_dir
    }
    _ => false,
  }
}

fn push_accepted_target(
  idx: usize,
  inner_norm: InternedPath,
  target: &mut Option<InternedPath>,
  hops: &mut Vec<InternedPath>,
) {
  if idx == 0 {
    *target = Some(inner_norm);
  } else {
    hops.push(inner_norm);
  }
}

pub(crate) fn build_resolved_targets_sync(
  logical: &LogicalPath,
  is_dir: bool,
  resolved: &[InternedPath],
  unreachable: bool,
  ignored: &IgnoredMatcher,
) -> ResolvedTargets {
  let accepted_logical = if is_dir {
    logical.normalized_dir()
  } else {
    logical.as_interned().clone()
  };

  let mut target = None;
  let mut hops = Vec::with_capacity(resolved.len().saturating_sub(1));
  for (idx, inner) in resolved.iter().enumerate() {
    if idx == 0 && unreachable {
      continue;
    }
    let inner_norm = if is_dir && idx == 0 {
      normalize_dir_path(inner)
    } else {
      inner.clone()
    };
    if inner_norm == accepted_logical || ignored.is_ignored_sync(inner_norm.as_str()) != Some(true)
    {
      push_accepted_target(idx, inner_norm, &mut target, &mut hops);
    }
  }
  ResolvedTargets { target, hops }
}

pub(crate) async fn filter_resolved_targets(
  logical: &LogicalPath,
  is_directory: bool,
  resolved: &[InternedPath],
  unreachable: bool,
  ignored: &IgnoredMatcher,
) -> ResolvedTargets {
  let accepted_logical = if is_directory {
    logical.normalized_dir()
  } else {
    logical.as_interned().clone()
  };

  let mut target = None;
  let mut hops = Vec::with_capacity(resolved.len().saturating_sub(1));
  for (idx, inner) in resolved.iter().enumerate() {
    if idx == 0 && unreachable {
      continue;
    }
    let inner_norm = if is_directory && idx == 0 {
      normalize_dir_path(inner)
    } else {
      inner.clone()
    };
    if inner_norm == accepted_logical
      || ignored.is_none()
      || !ignored.is_ignored(inner_norm.as_str()).await
    {
      push_accepted_target(idx, inner_norm, &mut target, &mut hops);
    }
  }
  ResolvedTargets { target, hops }
}

pub(crate) async fn spawn_resolve_link(
  logical: LogicalPath,
  is_dir: bool,
  classify: bool,
) -> (Arc<[InternedPath]>, bool) {
  let fallback = logical.as_interned().clone();
  super::run_blocking(move || {
    let resolved = LinkResolver::default().resolve_detailed(logical.as_interned());
    let unreachable = classify && is_link_target_unreachable(&logical, &resolved, is_dir);
    (resolved.paths, unreachable)
  })
  .await
  .unwrap_or_else(|| (Arc::from([fallback]), false))
}

#[inline(never)]
pub(crate) async fn resolve_with_link_state(
  logical: LogicalPath,
  is_dir: bool,
  ignored: &IgnoredMatcher,
) -> ResolvedTargets {
  let (resolved_paths, unreachable) = spawn_resolve_link(logical.clone(), is_dir, true).await;
  filter_resolved_targets(&logical, is_dir, &resolved_paths, unreachable, ignored).await
}

fn path_at_or_under(candidate: &InternedPath, root: &InternedPath) -> bool {
  candidate == root || candidate.as_path().starts_with(root.as_path())
}

fn path_overlaps(candidate: &InternedPath, changed: &InternedPath) -> bool {
  path_at_or_under(candidate, changed) || path_at_or_under(changed, candidate)
}

impl WatcherEngine {
  fn is_retained_rebind_candidate(&self, lsub: &LogicalSub) -> bool {
    if !lsub.hop_subs.is_empty() {
      return true;
    }
    let Some(target_sub) = lsub.target_sub else {
      return true;
    };
    let Some(sub) = self.subs.get(target_sub) else {
      return true;
    };
    self.dirs.get(sub.dir).is_none_or(|dw| !dw.exists)
  }

  pub(crate) fn collect_retained_symlink_rebinds(&self) -> Vec<(LogicalKind, LogicalPath)> {
    if !self.follow_symlinks {
      return Vec::new();
    }
    let mut out = Vec::new();
    for (kind, map) in [
      (LogicalKind::File, &self.logical_files),
      (LogicalKind::Directory, &self.logical_dirs),
      (LogicalKind::Missing, &self.logical_missing),
    ] {
      for (logical, lsub) in map {
        if self.is_retained_rebind_candidate(lsub) {
          out.push((kind, logical.clone()));
        }
      }
    }
    out
  }

  pub(crate) fn alloc_rebind_seq(&mut self) -> u64 {
    let seq = self.next_rebind_seq;
    self.next_rebind_seq += 1;
    seq
  }

  pub(crate) fn begin_rebind(&mut self, kind: LogicalKind, logical: &LogicalPath) -> Option<u64> {
    let seq = self.next_rebind_seq;
    let entry = self.logical_map_mut(kind).get_mut(logical)?;
    entry.rebind_seq = seq;
    self.next_rebind_seq += 1;
    Some(seq)
  }

  pub(crate) fn rebind_affected_logicals(&mut self, changed_path: &InternedPath) {
    if !self.follow_symlinks || self.closed {
      return;
    }
    let norm = normalize_dir_path(changed_path);
    let mut affected = Vec::new();
    for (kind, map) in [
      (LogicalKind::File, &self.logical_files),
      (LogicalKind::Directory, &self.logical_dirs),
      (LogicalKind::Missing, &self.logical_missing),
    ] {
      for (logical, lsub) in map {
        let logical_matches = path_at_or_under(&logical.normalized_dir(), &norm)
          || path_at_or_under(logical.as_interned(), &norm);
        let target_matches = lsub
          .target_sub
          .and_then(|sid| self.subs.get(sid))
          .is_some_and(|sub| {
            let sub_path = match &sub.target {
              super::types::SubTarget::Entry(entry) => entry,
              super::types::SubTarget::SelfDir { .. } => self
                .dirs
                .get(sub.dir)
                .map_or(logical.as_interned(), |dw| &dw.path),
            };
            path_at_or_under(sub_path, &norm)
          });
        let hop_matches = lsub.target_sub.is_none()
          && lsub.hop_subs.iter().any(|&sid| {
            self.subs.get(sid).is_some_and(|sub| match &sub.target {
              super::types::SubTarget::Entry(entry) => path_overlaps(entry, &norm),
              super::types::SubTarget::SelfDir { .. } => false,
            })
          });
        if logical_matches || target_matches || hop_matches {
          affected.push((kind, logical.clone()));
        }
      }
    }
    for (kind, logical) in affected {
      self.spawn_logical_rebind_with_notify(kind, logical, true);
    }
  }

  pub(crate) fn spawn_logical_rebind(&mut self, kind: LogicalKind, logical: LogicalPath) {
    self.spawn_logical_rebind_with_notify(kind, logical, false);
  }

  fn spawn_logical_rebind_with_notify(
    &mut self,
    kind: LogicalKind,
    logical: LogicalPath,
    notify_on_change: bool,
  ) {
    if !self.follow_symlinks || self.closed {
      return;
    }
    let Some(seq) = self.begin_rebind(kind, &logical) else {
      return;
    };
    let ignored = Arc::clone(&self.ignored);
    let tx = self.engine_tx.clone();
    let is_dir = kind == LogicalKind::Directory;
    let start_ms = current_time();

    super::spawn_detached(async move {
      let resolved = resolve_with_link_state(logical.clone(), is_dir, &ignored).await;
      tx.send(EngineMsg::LogicalRebindDone {
        kind,
        logical,
        seq,
        resolved,
        start_ms,
        notify_on_change,
      });
    });
  }

  pub(crate) fn commit_rebind(
    &mut self,
    kind: LogicalKind,
    logical: LogicalPath,
    seq: u64,
    resolved: ResolvedTargets,
    start_ms: u64,
    notify_on_change: bool,
  ) {
    let in_watch_batch = !notify_on_change && self.active_watch_batch.is_some();
    let (suppress_target_attach, suppress_hop_attaches) =
      if in_watch_batch && let Some(batch) = self.active_watch_batch.as_ref() {
        let suppress_target = resolved.target.as_ref().is_some_and(|target| {
          if kind == LogicalKind::Directory {
            batch
              .preexisting_external_dirs
              .contains(&normalize_dir_path(target))
          } else {
            batch.preexisting_external_entries.contains(target)
          }
        });
        let suppress_hops: SmallVec<[bool; 2]> = resolved
          .hops
          .iter()
          .map(|hop| batch.preexisting_external_entries.contains(hop))
          .collect();
        (suppress_target, suppress_hops)
      } else {
        (false, SmallVec::new())
      };
    let deferred = self.commit_rebind_inner(
      kind,
      logical,
      seq,
      resolved,
      start_ms,
      notify_on_change,
      suppress_target_attach,
      &suppress_hop_attaches,
      in_watch_batch,
    );
    if !deferred.is_empty()
      && let Some(batch) = self.active_watch_batch.as_mut()
    {
      batch.deferred_sub_closes.extend(deferred);
    }
  }

  #[allow(clippy::too_many_arguments)]
  pub(crate) fn commit_rebind_in_batch(
    &mut self,
    kind: LogicalKind,
    logical: LogicalPath,
    seq: u64,
    resolved: ResolvedTargets,
    start_ms: u64,
    preexisting_entries: &InternedPathSet,
    preexisting_dirs: &InternedPathSet,
    deferred_sub_closes: &mut Vec<SubId>,
  ) {
    let suppress_target_attach = resolved.target.as_ref().is_some_and(|target| {
      if kind == LogicalKind::Directory {
        preexisting_dirs.contains(&normalize_dir_path(target))
      } else {
        preexisting_entries.contains(target)
      }
    });
    let suppress_hop_attaches: SmallVec<[bool; 2]> = resolved
      .hops
      .iter()
      .map(|hop| preexisting_entries.contains(hop))
      .collect();
    let deferred = self.commit_rebind_inner(
      kind,
      logical,
      seq,
      resolved,
      start_ms,
      false,
      suppress_target_attach,
      &suppress_hop_attaches,
      true,
    );
    deferred_sub_closes.extend(deferred);
  }

  #[allow(clippy::too_many_arguments)]
  fn commit_rebind_inner(
    &mut self,
    kind: LogicalKind,
    logical: LogicalPath,
    seq: u64,
    resolved: ResolvedTargets,
    start_ms: u64,
    notify_on_change: bool,
    suppress_target_attach: bool,
    suppress_hop_attaches: &[bool],
    defer_sub_closes: bool,
  ) -> Vec<SubId> {
    let Some(existing) = self.logical_map(kind).get(&logical).cloned() else {
      return Vec::new();
    };
    if existing.rebind_seq != seq {
      return Vec::new();
    }
    self.apply_rebind_resolved(
      kind,
      logical,
      existing,
      resolved,
      start_ms,
      notify_on_change,
      suppress_target_attach,
      suppress_hop_attaches,
      defer_sub_closes,
    )
  }

  fn recover_sub_dir_if_present(&mut self, sub_id: SubId) -> bool {
    let Some(dir_id) = self.subs.get(sub_id).map(|sub| sub.dir) else {
      return false;
    };
    if self
      .dirs
      .get(dir_id)
      .is_some_and(|dw| !dw.exists && probe_directory(os_dir_path(&dw.path).as_ref()).0)
    {
      self.recover_directory(dir_id, current_time());
      return true;
    }
    false
  }

  fn hops_match_existing(&self, hops: &[InternedPath], existing_hops: &[SubId]) -> bool {
    let mut matched = 0usize;
    for hop in hops {
      if DirNode::owner_path(hop).is_none() {
        continue;
      }
      let Some(&sub_id) = existing_hops.get(matched) else {
        return false;
      };
      if !self
        .subs
        .get(sub_id)
        .is_some_and(|s| matches!(&s.target, super::types::SubTarget::Entry(e) if e == hop))
      {
        return false;
      }
      matched += 1;
    }
    matched == existing_hops.len()
  }

  #[inline(never)]
  #[allow(clippy::too_many_arguments)]
  fn apply_rebind_resolved(
    &mut self,
    kind: LogicalKind,
    logical: LogicalPath,
    existing: LogicalSub,
    resolved: ResolvedTargets,
    start_ms: u64,
    notify_on_change: bool,
    suppress_target_attach: bool,
    suppress_hop_attaches: &[bool],
    defer_sub_closes: bool,
  ) -> Vec<SubId> {
    let target_for_sub = resolved
      .target
      .as_ref()
      .filter(|p| kind == LogicalKind::Directory || DirNode::owner_path(p).is_some());
    let target_matches = match (target_for_sub, existing.target_sub) {
      (None, None) => true,
      (Some(new_target), Some(sub_id)) => self.subs.get(sub_id).is_some_and(|sub| {
        match (&sub.target, kind == LogicalKind::Directory) {
          (super::types::SubTarget::Entry(e), false) => e == new_target,
          (super::types::SubTarget::SelfDir { .. }, true) => self
            .dirs
            .get(sub.dir)
            .is_some_and(|d| d.path == *new_target),
          _ => false,
        }
      }),
      _ => false,
    };
    if target_matches && self.hops_match_existing(&resolved.hops, &existing.hop_subs) {
      if let Some(sub_id) = existing.target_sub
        && self.recover_sub_dir_if_present(sub_id)
        && !defer_sub_closes
      {
        let events = self.drain_dispatch();
        self.emit_resolved_if_any(events);
      }
      return Vec::new();
    }

    let has_resolved_target = resolved.target.is_some();
    let mut old_subs_to_close: Vec<SubId> = Vec::new();
    let entry_kind = match kind {
      LogicalKind::File => Some(ExternalEntryKind::File),
      LogicalKind::Missing => Some(ExternalEntryKind::Missing),
      LogicalKind::Directory => None,
    };

    let mut next_target_sub = None;
    if let Some(new_target) = resolved.target {
      let reused = existing.target_sub.filter(|&sub_id| {
        self
          .subs
          .get(sub_id)
          .is_some_and(|sub| match (&sub.target, entry_kind) {
            (super::types::SubTarget::Entry(e), Some(_)) => e == &new_target,
            (super::types::SubTarget::SelfDir { .. }, None) => {
              self.dirs.get(sub.dir).is_some_and(|d| d.path == new_target)
            }
            _ => false,
          })
      });
      if let Some(sub_id) = reused {
        next_target_sub = Some(sub_id);
        self.recover_sub_dir_if_present(sub_id);
      } else {
        if let Some(old_id) = existing.target_sub {
          old_subs_to_close.push(old_id);
        }
        next_target_sub = match entry_kind {
          Some(ek) => DirNode::owner_path(&new_target).map(|owner| {
            self.watch_entry_inner(
              &owner,
              new_target,
              start_ms,
              SubConsumer::ExternalEntry {
                kind: ek,
                logical: logical.clone(),
                suppress_initial_missing: kind == LogicalKind::File,
              },
              suppress_target_attach,
            )
          }),
          None => Some(self.watch_dir_inner(
            &new_target,
            start_ms,
            u32::MAX,
            SubConsumer::ExternalDir {
              logical: logical.clone(),
              suppress_initial_missing: true,
            },
            false,
            None,
            suppress_target_attach,
          )),
        };
      }
    } else if let Some(old_id) = existing.target_sub {
      old_subs_to_close.push(old_id);
    }

    let hop_kind = if kind == LogicalKind::Directory {
      ExternalEntryKind::DirHop
    } else {
      ExternalEntryKind::FileHop
    };
    let mut next_hops: SmallVec<[SubId; 2]> = SmallVec::new();
    for (idx, hop) in resolved.hops.into_iter().enumerate() {
      let reused = existing.hop_subs.iter().copied().find(|&sub_id| {
        self
          .subs
          .get(sub_id)
          .is_some_and(|s| matches!(&s.target, super::types::SubTarget::Entry(e) if e == &hop))
      });
      if let Some(sub_id) = reused {
        next_hops.push(sub_id);
      } else if let Some(owner) = DirNode::owner_path(&hop) {
        let suppress_hop_attach = suppress_hop_attaches.get(idx).copied().unwrap_or(false);
        next_hops.push(self.watch_entry_inner(
          &owner,
          hop,
          start_ms,
          SubConsumer::ExternalEntry {
            kind: hop_kind,
            logical: logical.clone(),
            suppress_initial_missing: false,
          },
          suppress_hop_attach,
        ));
      }
    }
    for old_hop in existing.hop_subs {
      if !next_hops.contains(&old_hop) {
        old_subs_to_close.push(old_hop);
      }
    }

    if let Some(slot) = self.logical_map_mut(kind).get_mut(&logical) {
      slot.target_sub = next_target_sub;
      slot.hop_subs = next_hops;
    }

    if defer_sub_closes {
      for &sub_id in &old_subs_to_close {
        if let Some(sub) = self.subs.get_mut(sub_id) {
          sub.detached = true;
        }
      }
      return old_subs_to_close;
    }

    for sub_id in old_subs_to_close {
      self.close_sub(sub_id);
    }
    self.run_cycle_gc_if_needed();
    let mut events = self.drain_dispatch();
    if notify_on_change && has_resolved_target && kind != LogicalKind::Missing {
      let p = logical.into_interned();
      let ev = FsEvent {
        path: p.clone(),
        kind: FsEventKind::Change,
      };
      let batch = events.get_or_insert_with(|| ResolvedEvents {
        dependencies: Vec::new(),
        raw: Vec::new(),
        recovered: Vec::new(),
      });
      if !batch.dependencies.iter().any(|item| item.path == ev.path) {
        batch.dependencies.push(ev);
      }
      if !batch.raw.iter().any(|item| item.path == p)
        && !batch.recovered.iter().any(|item| item.path == p)
      {
        batch.raw.push(RawEvent {
          path: p,
          kind: RawEventKind::Change,
        });
      }
    }
    self.emit_resolved_if_any(events);
    Vec::new()
  }
}
