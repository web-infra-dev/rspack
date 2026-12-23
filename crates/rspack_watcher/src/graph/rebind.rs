use std::{io::ErrorKind, sync::Arc};

use rspack_paths::{InternedPath, InternedPathSet, Utf8Path};
use rspack_util::{
  fx_hash::{FxHashMap, FxHashSet},
  time::current_time,
};
use smallvec::SmallVec;

use super::{
  dir_node::DirNode,
  engine::WatcherEngine,
  types::{
    DirId, ExternalEntryKind, LogicalKind, LogicalSub, ResolvedTargets, SubConsumer, SubId,
    SubTarget,
  },
};
use crate::{
  IgnoredMatcher,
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
  let mut ignored_hops = Vec::new();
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
    } else if idx > 0 {
      ignored_hops.push(inner_norm);
    }
  }
  ResolvedTargets {
    target,
    hops,
    ignored_hops,
  }
}

#[inline(never)]
pub(crate) async fn is_ignored_cached(
  ignored: &IgnoredMatcher,
  path: &InternedPath,
  cache: &mut FxHashMap<InternedPath, bool>,
) -> bool {
  if ignored.is_none() {
    return false;
  }
  if let Some(&cached) = cache.get(path) {
    return cached;
  }
  let res = ignored.is_ignored(path.as_str()).await;
  cache.insert(path.clone(), res);
  res
}

#[inline(never)]
pub(crate) async fn filter_resolved_targets_cached(
  logical: &LogicalPath,
  is_directory: bool,
  resolved: &[InternedPath],
  unreachable: bool,
  ignored: &IgnoredMatcher,
  ignored_cache: &mut FxHashMap<InternedPath, bool>,
) -> ResolvedTargets {
  let accepted_logical = if is_directory {
    logical.normalized_dir()
  } else {
    logical.as_interned().clone()
  };

  let mut target = None;
  let mut hops = Vec::with_capacity(resolved.len().saturating_sub(1));
  let mut ignored_hops = Vec::new();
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
      || !is_ignored_cached(ignored, &inner_norm, ignored_cache).await
    {
      push_accepted_target(idx, inner_norm, &mut target, &mut hops);
    } else if idx > 0 {
      ignored_hops.push(inner_norm);
    }
  }
  ResolvedTargets {
    target,
    hops,
    ignored_hops,
  }
}

#[cfg(feature = "testing")]
pub(crate) async fn filter_resolved_targets(
  logical: &LogicalPath,
  is_directory: bool,
  resolved: &[InternedPath],
  unreachable: bool,
  ignored: &IgnoredMatcher,
) -> ResolvedTargets {
  let mut cache = FxHashMap::default();
  filter_resolved_targets_cached(
    logical,
    is_directory,
    resolved,
    unreachable,
    ignored,
    &mut cache,
  )
  .await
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

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct CachedHopState {
  resolved: ResolvedLink,
  reachable: bool,
}

impl CachedHopState {
  pub(crate) fn probe(hop: &InternedPath, resolver: &mut LinkResolver) -> Self {
    let resolved = resolver.resolve_detailed(hop);
    let reachable = if resolved.requires_dir || resolved.broken_parent_dir {
      std::fs::metadata(os_dir_path(hop).as_ref()).is_ok()
    } else {
      true
    };
    Self {
      resolved,
      reachable,
    }
  }
}

pub(crate) type BatchLinkResolution = (
  Vec<(LogicalKind, LogicalPath, Arc<[InternedPath]>, bool)>,
  Vec<(InternedPath, CachedHopState)>,
);

#[inline(never)]
pub(crate) async fn resolve_links_batch(
  requests: Vec<(LogicalKind, LogicalPath)>,
  mut resolver: LinkResolver,
) -> BatchLinkResolution {
  super::run_blocking(move || {
    let mut results = Vec::with_capacity(requests.len());
    let mut seen_hops = InternedPathSet::default();
    let mut hop_updates = Vec::new();
    for (kind, logical) in requests {
      let is_dir = kind == LogicalKind::Directory;
      let resolved = resolver.resolve_detailed(logical.as_interned());
      let unreachable = is_link_target_unreachable(&logical, &resolved, is_dir);
      for hop in resolved.paths.iter().skip(1) {
        if seen_hops.insert(hop.clone()) {
          let hop_state = CachedHopState::probe(hop, &mut resolver);
          hop_updates.push((hop.clone(), hop_state));
        }
      }
      results.push((kind, logical, resolved.paths, unreachable));
    }
    (results, hop_updates)
  })
  .await
  .unwrap_or_default()
}

fn has_ancestor_in(path: &Utf8Path, roots: &FxHashSet<&Utf8Path>) -> bool {
  path.ancestors().any(|ancestor| roots.contains(ancestor))
}

impl WatcherEngine {
  pub(crate) fn mark_dirty_file_or_missing_rebind(&mut self, logical: &LogicalPath) {
    if !self.follow_symlinks || self.closed {
      return;
    }
    if self.logical_files.contains_key(logical) {
      self
        .dirty_rebinds
        .insert((LogicalKind::File, logical.clone()));
    }
    if self.logical_missing.contains_key(logical) {
      self
        .dirty_rebinds
        .insert((LogicalKind::Missing, logical.clone()));
    }
  }

  pub(crate) fn mark_dirty_rebinds_under(&mut self, changed_path: &InternedPath) {
    if !self.follow_symlinks || self.closed {
      return;
    }
    self
      .dirty_rebind_roots
      .insert(normalize_dir_path(changed_path));
  }

  pub(crate) fn record_resolved_hops(
    &mut self,
    hops: &[InternedPath],
    resolver: &mut LinkResolver,
  ) {
    for hop in hops {
      if !self.hop_resolved.contains_key(hop) {
        let state = CachedHopState::probe(hop, resolver);
        self.hop_resolved.insert(hop.clone(), state);
      }
    }
  }

  pub(crate) fn apply_hop_updates(&mut self, updates: Vec<(InternedPath, CachedHopState)>) {
    for (hop, state) in updates {
      match self.hop_resolved.get(&hop) {
        None => {
          self.hop_resolved.insert(hop, state);
        }
        Some(prev) if *prev != state => {
          // A shared hop diverged mid-batch between retained probing and async resolution;
          // evicting it forces the next `watch()` to rebind every subscriber through it.
          self.hop_resolved.remove(&hop);
        }
        Some(_) => {}
      }
    }
  }

  fn matches_dirty_roots(
    &self,
    logical: &LogicalPath,
    lsub: &LogicalSub,
    root_paths: &FxHashSet<&Utf8Path>,
    root_ancestors: &FxHashSet<&Utf8Path>,
  ) -> bool {
    if has_ancestor_in(logical.normalized_dir().as_path(), root_paths)
      || has_ancestor_in(logical.as_path(), root_paths)
    {
      return true;
    }
    let target_matches = lsub
      .target_sub
      .and_then(|sid| self.subs.get(sid))
      .is_some_and(|sub| {
        let sub_path = match &sub.target {
          SubTarget::Entry(entry) => entry.as_path(),
          SubTarget::SelfDir { .. } => self
            .dirs
            .get(sub.dir)
            .map_or(logical.as_path(), |dw| dw.path.as_path()),
        };
        has_ancestor_in(sub_path, root_paths)
      });
    if target_matches {
      return true;
    }
    lsub.target_sub.is_none()
      && (lsub.hop_subs.iter().any(|&sid| {
        self.subs.get(sid).is_some_and(|sub| match &sub.target {
          SubTarget::Entry(entry) => {
            has_ancestor_in(entry.as_path(), root_paths) || root_ancestors.contains(entry.as_path())
          }
          SubTarget::SelfDir { .. } => false,
        })
      }) || lsub.ignored_hops.iter().any(|entry| {
        has_ancestor_in(entry.as_path(), root_paths) || root_ancestors.contains(entry.as_path())
      }))
  }

  #[inline(never)]
  pub(crate) fn collect_retained_symlink_rebinds(
    &mut self,
    resolver: Option<&mut LinkResolver>,
  ) -> Vec<(LogicalKind, LogicalPath)> {
    let dirty = std::mem::take(&mut self.dirty_rebinds);
    let dirty_roots = std::mem::take(&mut self.dirty_rebind_roots);
    if !self.follow_symlinks {
      return Vec::new();
    }

    let mut unique_hops = InternedPathSet::default();
    for sub in self.subs.values() {
      if !sub.is_active() {
        continue;
      }
      if matches!(
        sub.consumer,
        SubConsumer::ExternalEntry {
          kind: ExternalEntryKind::FileHop | ExternalEntryKind::DirHop,
          ..
        }
      ) && let SubTarget::Entry(entry) = &sub.target
      {
        unique_hops.insert(entry.clone());
      }
    }

    for map in [
      &self.logical_files,
      &self.logical_dirs,
      &self.logical_missing,
    ] {
      for lsub in map.values() {
        for hop in &lsub.ignored_hops {
          unique_hops.insert(hop.clone());
        }
      }
    }

    let mut changed_hops = InternedPathSet::default();
    if let Some(resolver) = resolver {
      for hop in &unique_hops {
        let current = CachedHopState::probe(hop, resolver);
        let unchanged = self
          .hop_resolved
          .get(hop)
          .is_some_and(|prev| *prev == current);
        if !unchanged {
          changed_hops.insert(hop.clone());
          self.hop_resolved.insert(hop.clone(), current);
        }
      }
    }
    self.hop_resolved.retain(|hop, _| unique_hops.contains(hop));

    let mut recoverable_absent_dirs: FxHashSet<DirId> = FxHashSet::default();
    for (dir_id, dw) in &self.dirs {
      if !dw.exists && probe_directory(os_dir_path(&dw.path).as_ref()).0 {
        recoverable_absent_dirs.insert(dir_id);
      }
    }

    let root_paths: FxHashSet<&Utf8Path> = dirty_roots.iter().map(|p| p.as_path()).collect();
    let mut root_ancestors: FxHashSet<&Utf8Path> = FxHashSet::default();
    for root in &dirty_roots {
      for ancestor in root.as_path().ancestors() {
        root_ancestors.insert(ancestor);
      }
    }

    let mut out = Vec::new();
    for (kind, map) in [
      (LogicalKind::File, &self.logical_files),
      (LogicalKind::Directory, &self.logical_dirs),
      (LogicalKind::Missing, &self.logical_missing),
    ] {
      for (logical, lsub) in map {
        let needs_target_rebind = match lsub.target_sub {
          None => true,
          Some(target_sub) => match self.subs.get(target_sub) {
            None => true,
            Some(sub) => match self.dirs.get(sub.dir) {
              None => true,
              Some(dw) => dw.is_symlink_dir || recoverable_absent_dirs.contains(&sub.dir),
            },
          },
        };
        let hop_changed = !changed_hops.is_empty()
          && (lsub.hop_subs.iter().any(|&sid| {
            self.subs.get(sid).is_some_and(|sub| match &sub.target {
              SubTarget::Entry(entry) => changed_hops.contains(entry),
              SubTarget::SelfDir { .. } => false,
            })
          }) || lsub
            .ignored_hops
            .iter()
            .any(|hop| changed_hops.contains(hop)));
        let is_dirty = (!dirty.is_empty() && dirty.contains(&(kind, logical.clone())))
          || (!dirty_roots.is_empty()
            && self.matches_dirty_roots(logical, lsub, &root_paths, &root_ancestors));
        if needs_target_rebind || hop_changed || is_dirty {
          out.push((kind, logical.clone()));
        }
      }
    }
    out
  }

  #[allow(clippy::too_many_arguments)]
  pub(crate) fn commit_rebind_in_batch(
    &mut self,
    kind: LogicalKind,
    logical: LogicalPath,
    resolved: ResolvedTargets,
    start_ms: u64,
    preexisting_entries: &InternedPathSet,
    preexisting_dirs: &InternedPathSet,
    deferred_sub_closes: &mut Vec<SubId>,
  ) {
    let Some(existing) = self.logical_map(kind).get(&logical).cloned() else {
      return;
    };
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
    let deferred = self.apply_rebind_resolved(
      kind,
      logical,
      existing,
      resolved,
      start_ms,
      suppress_target_attach,
      &suppress_hop_attaches,
    );
    deferred_sub_closes.extend(deferred);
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
    suppress_target_attach: bool,
    suppress_hop_attaches: &[bool],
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
      if let Some(slot) = self.logical_map_mut(kind).get_mut(&logical) {
        slot.ignored_hops = resolved.ignored_hops;
      }
      if let Some(sub_id) = existing.target_sub {
        self.recover_sub_dir_if_present(sub_id);
      }
      return Vec::new();
    }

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
      slot.ignored_hops = resolved.ignored_hops;
    }

    for &sub_id in &old_subs_to_close {
      if let Some(sub) = self.subs.get_mut(sub_id) {
        sub.detached = true;
      }
    }
    old_subs_to_close
  }
}
