use std::{sync::Arc, time::SystemTime};

use rspack_paths::{AssertUtf8, InternedPath, InternedPathSet, Utf8PathBuf as PathBuf};
use rspack_util::{
  fx_hash::{FxHashMap, FxHashSet},
  time::{current_time, system_time_to_millis},
};
use tokio::sync::oneshot;

use super::{
  dir_attach::{PathPresence, probe_entry_presence},
  dir_node::DirNode,
  engine::{ActiveWatchBatch, WatcherEngine},
  messages::{EngineMsg, ResolvedWatchItem},
  rebind::{
    CachedHopState, build_resolved_targets_sync, filter_resolved_targets_cached, is_ignored_cached,
    is_link_target_unreachable, resolve_links_batch,
  },
  types::{
    ChangeKind, DirId, ExternalEntryKind, LogicalKind, LogicalSub, ResolvedTargets, SubConsumer,
    SubTarget,
  },
};
use crate::{
  ResolvedEvents,
  link_resolver::LinkResolver,
  paths::{LogicalPath, os_dir_path},
  scan::ScanMode,
  time::probe_directory,
};

#[derive(Default)]
pub(crate) struct DeferredBatchScans {
  order: Vec<(DirId, ScanMode)>,
  index: FxHashMap<DirId, usize>,
}

impl DeferredBatchScans {
  pub(crate) fn push(&mut self, dir_id: DirId, mode: ScanMode) {
    if let Some(&idx) = self.index.get(&dir_id) {
      if mode.is_initial() {
        self.order[idx].1 = ScanMode::Initial;
      }
    } else {
      let idx = self.order.len();
      self.index.insert(dir_id, idx);
      self.order.push((dir_id, mode));
    }
  }
}

impl WatcherEngine {
  pub(crate) fn collect_preexisting_external_targets(&self) -> (InternedPathSet, InternedPathSet) {
    let mut entries = InternedPathSet::default();
    let mut dirs = InternedPathSet::default();
    for sub in self.subs.values() {
      if sub.closed {
        continue;
      }
      match &sub.consumer {
        SubConsumer::ExternalEntry { .. } => {
          if let SubTarget::Entry(entry) = &sub.target {
            entries.insert(entry.clone());
          }
        }
        SubConsumer::ExternalDir { .. } => {
          if let Some(dw) = self.dirs.get(sub.dir) {
            dirs.insert(dw.path.clone());
          }
        }
        SubConsumer::NestedChild { .. }
        | SubConsumer::ParentGuard { .. }
        | SubConsumer::SymlinkFileTarget { .. } => {}
      }
    }
    (entries, dirs)
  }

  pub(crate) fn begin_batch_scan_coalescing(&mut self) {
    self.deferred_batch_scans = Some(DeferredBatchScans::default());
  }

  pub(crate) fn flush_deferred_batch_scans(&mut self) {
    let Some(batch) = self.deferred_batch_scans.take() else {
      return;
    };
    for (dir_id, mode) in batch.order {
      self.schedule_scan(dir_id, mode);
    }
  }
}

pub(crate) fn absolutize(base_dir: &mut Option<PathBuf>, path: InternedPath) -> LogicalPath {
  if path.is_absolute() {
    return LogicalPath::new(path);
  }
  let dir = base_dir.get_or_insert_with(|| {
    std::env::current_dir().map_or_else(|_| PathBuf::new(), AssertUtf8::assert_utf8)
  });
  LogicalPath::new(InternedPath::from(dir.join(path.as_path())))
}

#[cfg(feature = "testing")]
pub(crate) async fn resolve_item_targets(
  kind: LogicalKind,
  logical: &LogicalPath,
  follow_symlinks: bool,
  ignored: &crate::IgnoredMatcher,
) -> Option<ResolvedTargets> {
  if !ignored.is_none() && ignored.is_ignored(logical.as_str()).await {
    return None;
  }
  if !follow_symlinks {
    let target = if kind == LogicalKind::Directory {
      logical.normalized_dir()
    } else {
      logical.as_interned().clone()
    };
    return Some(ResolvedTargets {
      target: Some(target),
      hops: Vec::new(),
      ignored_hops: Vec::new(),
    });
  }
  let is_dir = kind == LogicalKind::Directory;
  let (resolved_paths, unreachable) =
    super::rebind::spawn_resolve_link(logical.clone(), is_dir, true).await;
  Some(
    super::rebind::filter_resolved_targets(logical, is_dir, &resolved_paths, unreachable, ignored)
      .await,
  )
}

impl WatcherEngine {
  pub(crate) fn start_watch_batch(
    &mut self,
    files: (Vec<InternedPath>, Vec<InternedPath>),
    directories: (Vec<InternedPath>, Vec<InternedPath>),
    missing: (Vec<InternedPath>, Vec<InternedPath>),
    start_time: SystemTime,
    done: oneshot::Sender<()>,
  ) -> Option<ResolvedEvents> {
    let start_ms = system_time_to_millis(start_time);
    let mut base_dir = None;
    let mut deferred_close = Vec::new();

    self.take_removed_logical(
      LogicalKind::File,
      &files.1,
      &mut base_dir,
      &mut deferred_close,
    );
    self.take_removed_logical(
      LogicalKind::Missing,
      &missing.1,
      &mut base_dir,
      &mut deferred_close,
    );
    self.take_removed_logical(
      LogicalKind::Directory,
      &directories.1,
      &mut base_dir,
      &mut deferred_close,
    );

    let add_files: Vec<_> = files
      .0
      .into_iter()
      .map(|p| absolutize(&mut base_dir, p))
      .collect();
    let add_dirs: Vec<_> = directories
      .0
      .into_iter()
      .map(|p| absolutize(&mut base_dir, p))
      .collect();
    let add_missing: Vec<_> = missing
      .0
      .into_iter()
      .map(|p| absolutize(&mut base_dir, p))
      .collect();
    let mut resolver = self.follow_symlinks.then(LinkResolver::default);
    let retained_rebinds = self.collect_retained_symlink_rebinds(resolver.as_mut());
    let (preexisting_entries, preexisting_dirs) = if retained_rebinds.is_empty() {
      (InternedPathSet::default(), InternedPathSet::default())
    } else {
      self.collect_preexisting_external_targets()
    };
    let pure_removal = add_files.is_empty()
      && add_dirs.is_empty()
      && add_missing.is_empty()
      && retained_rebinds.is_empty();
    let demote_ignore_candidates = if self.ignored.is_async() {
      self.collect_demote_ignore_candidates(&deferred_close, &add_dirs)
    } else {
      Vec::new()
    };

    if !self.ignored.is_async() || (pure_removal && demote_ignore_candidates.is_empty()) {
      self.begin_batch_scan_coalescing();
      self.recover_absent_readable_dirs();
      for (kind, list) in [
        (LogicalKind::File, add_files),
        (LogicalKind::Directory, add_dirs),
        (LogicalKind::Missing, add_missing),
      ] {
        for logical in list {
          if let Some(resolved) = self.resolve_sync(kind, &logical, resolver.as_mut()) {
            if let Some(res) = resolver.as_mut() {
              self.record_resolved_hops(&resolved.hops, res);
              self.record_resolved_hops(&resolved.ignored_hops, res);
            }
            self.attach_resolved_item(kind, logical, resolved, start_ms, false);
          }
        }
      }
      let mut rebinds = Vec::with_capacity(retained_rebinds.len());
      for (kind, logical) in retained_rebinds {
        if let Some(resolved) = self.resolve_sync(kind, &logical, resolver.as_mut()) {
          if let Some(res) = resolver.as_mut() {
            self.record_resolved_hops(&resolved.hops, res);
            self.record_resolved_hops(&resolved.ignored_hops, res);
          }
          rebinds.push(ResolvedWatchItem {
            kind,
            logical,
            resolved,
          });
        }
      }
      return self.finish_watch_batch_commit(
        rebinds,
        start_ms,
        deferred_close,
        &InternedPathSet::default(),
        &preexisting_entries,
        &preexisting_dirs,
        Vec::new(),
        done,
      );
    }

    self.begin_batch_scan_coalescing();
    self.recover_absent_readable_dirs();
    let batch_id = self.next_batch_id;
    self.next_batch_id += 1;
    self.active_watch_batch = Some(ActiveWatchBatch {
      batch_id,
      start_ms,
      has_pending_rebinds: !retained_rebinds.is_empty(),
      deferred_close,
      deferred_initial_missing: Vec::new(),
      preexisting_external_entries: preexisting_entries,
      preexisting_external_dirs: preexisting_dirs,
    });

    let tx = self.engine_tx.clone();
    let ignored = Arc::clone(&self.ignored);
    super::spawn_detached(async move {
      let add_count = add_files.len() + add_dirs.len() + add_missing.len();
      let mut all_requests = Vec::with_capacity(add_count + retained_rebinds.len());
      for (kind, list) in [
        (LogicalKind::File, add_files),
        (LogicalKind::Directory, add_dirs),
        (LogicalKind::Missing, add_missing),
      ] {
        for logical in list {
          all_requests.push((kind, logical));
        }
      }
      for item in retained_rebinds {
        all_requests.push(item);
      }

      let mut ignored_cache: FxHashMap<InternedPath, bool> = FxHashMap::default();
      let mut rebinds = Vec::with_capacity(all_requests.len().saturating_sub(add_count));
      let hop_updates = if let Some(resolver) = resolver
        && !all_requests.is_empty()
      {
        let (resolved_batch, hop_updates) = resolve_links_batch(all_requests, resolver).await;
        for (idx, (kind, logical, paths, unreachable)) in resolved_batch.into_iter().enumerate() {
          let is_add = idx < add_count;
          if is_add && is_ignored_cached(&ignored, logical.as_interned(), &mut ignored_cache).await
          {
            continue;
          }
          let resolved = filter_resolved_targets_cached(
            &logical,
            kind == LogicalKind::Directory,
            &paths,
            unreachable,
            &ignored,
            &mut ignored_cache,
          )
          .await;
          let item = ResolvedWatchItem {
            kind,
            logical,
            resolved,
          };
          if is_add {
            tx.send(EngineMsg::WatchItemReady { batch_id, item });
          } else {
            rebinds.push(item);
          }
        }
        hop_updates
      } else {
        for (idx, (kind, logical)) in all_requests.into_iter().enumerate() {
          let is_add = idx < add_count;
          if is_add && is_ignored_cached(&ignored, logical.as_interned(), &mut ignored_cache).await
          {
            continue;
          }
          let target = if kind == LogicalKind::Directory {
            logical.normalized_dir()
          } else {
            logical.as_interned().clone()
          };
          let item = ResolvedWatchItem {
            kind,
            logical,
            resolved: ResolvedTargets {
              target: Some(target),
              hops: Vec::new(),
              ignored_hops: Vec::new(),
            },
          };
          if is_add {
            tx.send(EngineMsg::WatchItemReady { batch_id, item });
          } else {
            rebinds.push(item);
          }
        }
        Vec::new()
      };
      let mut ignored_demote_paths = InternedPathSet::default();
      for path in demote_ignore_candidates {
        if is_ignored_cached(&ignored, &path, &mut ignored_cache).await {
          ignored_demote_paths.insert(path);
        }
      }
      tx.send(EngineMsg::WatchBatchDone {
        batch_id,
        rebinds,
        hop_updates,
        ignored_demote_paths,
        done,
      });
    });
    None
  }

  pub(crate) fn on_watch_item_ready(&mut self, batch_id: u64, item: ResolvedWatchItem) {
    let Some(batch) = self.active_watch_batch.as_mut() else {
      return;
    };
    if batch.batch_id != batch_id {
      return;
    }
    let start_ms = batch.start_ms;
    self.attach_resolved_item(item.kind, item.logical, item.resolved, start_ms, false);
  }

  #[allow(clippy::too_many_arguments)]
  fn finish_watch_batch_commit(
    &mut self,
    rebinds: Vec<ResolvedWatchItem>,
    start_ms: u64,
    deferred_close: Vec<LogicalSub>,
    ignored_demote_paths: &InternedPathSet,
    preexisting_entries: &InternedPathSet,
    preexisting_dirs: &InternedPathSet,
    deferred_initial_missing: Vec<super::types::DirEvent>,
    done: oneshot::Sender<()>,
  ) -> Option<ResolvedEvents> {
    let mut deferred_sub_closes = Vec::new();
    for rebind in rebinds {
      self.commit_rebind_in_batch(
        rebind.kind,
        rebind.logical,
        rebind.resolved,
        start_ms,
        preexisting_entries,
        preexisting_dirs,
        &mut deferred_sub_closes,
      );
    }
    self.suppress_masked_attach_removals();
    self.finish_watch_removals(deferred_close, ignored_demote_paths);
    self.close_subs(deferred_sub_closes);
    self.reconcile_symlink_scopes();
    self.recover_absent_readable_dirs();
    self.dispatch_queue.extend(deferred_initial_missing);
    let events = self.drain_dispatch();
    self.waiting_watch_dones.push(done);
    events
  }

  pub(crate) fn on_watch_batch_done(
    &mut self,
    batch_id: u64,
    rebinds: Vec<ResolvedWatchItem>,
    hop_updates: Vec<(InternedPath, CachedHopState)>,
    ignored_demote_paths: InternedPathSet,
    done: oneshot::Sender<()>,
  ) -> Option<ResolvedEvents> {
    let Some(batch) = self.active_watch_batch.take() else {
      let _ = done.send(());
      return None;
    };
    if batch.batch_id != batch_id {
      self.active_watch_batch = Some(batch);
      let _ = done.send(());
      return None;
    }
    self.apply_hop_updates(hop_updates);
    self.finish_watch_batch_commit(
      rebinds,
      batch.start_ms,
      batch.deferred_close,
      &ignored_demote_paths,
      &batch.preexisting_external_entries,
      &batch.preexisting_external_dirs,
      batch.deferred_initial_missing,
      done,
    )
  }

  fn detach_logical_sub(&mut self, sub: &LogicalSub) {
    for sub_id in sub
      .target_sub
      .into_iter()
      .chain(sub.hop_subs.iter().copied())
    {
      if let Some(entry) = self.subs.get_mut(sub_id) {
        entry.detached = true;
      }
    }
  }

  pub(crate) fn take_removed_logical(
    &mut self,
    kind: LogicalKind,
    removed: &[InternedPath],
    base_dir: &mut Option<PathBuf>,
    out: &mut Vec<LogicalSub>,
  ) {
    for path in removed {
      let logical = absolutize(base_dir, path.clone());
      if let Some(sub) = self.logical_map_mut(kind).remove(&logical) {
        if kind == LogicalKind::Missing {
          let norm = logical.normalized_dir();
          if let Some(list) = self.logical_missing_by_norm.get_mut(&norm) {
            list.retain(|item| item != &logical);
            if list.is_empty() {
              self.logical_missing_by_norm.remove(&norm);
            }
          }
        }
        self.detach_logical_sub(&sub);
        out.push(sub);
      }
    }
  }

  fn resolve_sync(
    &self,
    kind: LogicalKind,
    logical: &LogicalPath,
    resolver: Option<&mut LinkResolver>,
  ) -> Option<ResolvedTargets> {
    if self.ignored.is_ignored_sync(logical.as_str()) == Some(true) {
      return None;
    }
    let Some(resolver) = resolver else {
      let target = if kind == LogicalKind::Directory {
        logical.normalized_dir()
      } else {
        logical.as_interned().clone()
      };
      return Some(ResolvedTargets {
        target: Some(target),
        hops: Vec::new(),
        ignored_hops: Vec::new(),
      });
    };

    let is_dir = kind == LogicalKind::Directory;
    let resolved = resolver.resolve_detailed(logical.as_interned());
    let unreachable = is_link_target_unreachable(logical, &resolved, is_dir);
    Some(build_resolved_targets_sync(
      logical,
      is_dir,
      &resolved.paths,
      unreachable,
      &self.ignored,
    ))
  }

  pub(crate) fn attach_resolved_item(
    &mut self,
    kind: LogicalKind,
    logical: LogicalPath,
    resolved: ResolvedTargets,
    start_ms: u64,
    suppress_initial_missing: bool,
  ) {
    if self.logical_map(kind).contains_key(&logical) {
      return;
    }
    let mut lsub = LogicalSub {
      ignored_hops: resolved.ignored_hops,
      ..LogicalSub::default()
    };
    match kind {
      LogicalKind::File | LogicalKind::Missing => {
        let entry_kind = if kind == LogicalKind::File {
          ExternalEntryKind::File
        } else {
          ExternalEntryKind::Missing
        };
        if let Some(target) = resolved.target
          && let Some(owner) = DirNode::owner_path(&target)
        {
          lsub.target_sub = Some(self.watch_entry(
            &owner,
            target,
            start_ms,
            SubConsumer::ExternalEntry {
              kind: entry_kind,
              logical: logical.clone(),
              suppress_initial_missing,
            },
          ));
        }
        for hop in resolved.hops {
          if let Some(owner) = DirNode::owner_path(&hop) {
            lsub.hop_subs.push(self.watch_entry(
              &owner,
              hop,
              start_ms,
              SubConsumer::ExternalEntry {
                kind: ExternalEntryKind::FileHop,
                logical: logical.clone(),
                suppress_initial_missing: false,
              },
            ));
          }
        }
      }
      LogicalKind::Directory => {
        if let Some(target) = resolved.target {
          lsub.target_sub = Some(self.watch_dir(
            &target,
            start_ms,
            u32::MAX,
            SubConsumer::ExternalDir {
              logical: logical.clone(),
              suppress_initial_missing: false,
            },
            false,
          ));
        }
        for hop in resolved.hops {
          if let Some(owner) = DirNode::owner_path(&hop) {
            lsub.hop_subs.push(self.watch_entry(
              &owner,
              hop,
              start_ms,
              SubConsumer::ExternalEntry {
                kind: ExternalEntryKind::DirHop,
                logical: logical.clone(),
                suppress_initial_missing: false,
              },
            ));
          }
        }
      }
    }
    if kind == LogicalKind::Missing {
      self
        .logical_missing_by_norm
        .entry(logical.normalized_dir())
        .or_default()
        .push(logical.clone());
    }
    self.logical_map_mut(kind).insert(logical, lsub);
  }

  pub(crate) fn collect_demote_ignore_candidates(
    &self,
    deferred_close: &[LogicalSub],
    add_dirs: &[LogicalPath],
  ) -> Vec<InternedPath> {
    let added_dir_norms: FxHashSet<InternedPath> =
      add_dirs.iter().map(LogicalPath::normalized_dir).collect();
    let mut seen = InternedPathSet::default();
    let mut candidates = Vec::new();
    for lsub in deferred_close {
      let Some(target_sub) = lsub.target_sub else {
        continue;
      };
      let Some(sub) = self.subs.get(target_sub) else {
        continue;
      };
      if !matches!(sub.consumer, SubConsumer::ExternalDir { .. }) {
        continue;
      }
      let Some(mut current) = self.dirs.get(sub.dir).map(|d| d.path.clone()) else {
        continue;
      };
      let mut chain = Vec::new();
      let mut last_match_len = None;
      loop {
        let Some(parent_path) = DirNode::owner_path(&current) else {
          break;
        };
        if parent_path == current {
          break;
        }
        chain.push(current);
        if self
          .dir_by_path
          .get(&parent_path)
          .is_some_and(|&id| self.dirs[id].nested_watching)
          || added_dir_norms.contains(&parent_path)
        {
          last_match_len = Some(chain.len());
        }
        current = parent_path;
      }
      if let Some(len) = last_match_len {
        for path in chain.into_iter().take(len) {
          if seen.insert(path.clone()) {
            candidates.push(path);
          }
        }
      }
    }
    candidates
  }

  pub(crate) fn finish_watch_removals(
    &mut self,
    deferred: Vec<LogicalSub>,
    ignored_demote_paths: &InternedPathSet,
  ) {
    let mut to_close = Vec::with_capacity(deferred.len() * 2);
    for lsub in deferred {
      if let Some(target_sub) = lsub.target_sub
        && let Some(sub) = self.subs.get(target_sub)
        && matches!(sub.consumer, SubConsumer::ExternalDir { .. })
      {
        let dir_id = sub.dir;
        self.demote_dir_to_active_ancestor(dir_id, ignored_demote_paths);
      }
      if let Some(sub) = lsub.target_sub {
        to_close.push(sub);
      }
      to_close.extend(lsub.hop_subs);
    }
    self.close_subs(to_close);
  }

  /// Preserves child `DirNode` state (including `last_removal`) when an explicit
  /// child directory subscription is replaced by an ancestor context subscription.
  fn demote_dir_to_active_ancestor(
    &mut self,
    dir_id: DirId,
    ignored_demote_paths: &InternedPathSet,
  ) {
    let Some(start_path) = self.dirs.get(dir_id).map(|d| d.path.clone()) else {
      return;
    };
    let mut chain = Vec::new();
    let mut current = start_path.clone();
    loop {
      let Some(parent_path) = DirNode::owner_path(&current) else {
        return;
      };
      let is_ignored = if self.ignored.is_none() {
        false
      } else {
        match self.ignored.is_ignored_sync(current.as_str()) {
          Some(v) => v,
          None => ignored_demote_paths.contains(&current),
        }
      };
      if is_ignored {
        return;
      }
      let (is_dir, is_sym, _) = probe_directory(os_dir_path(&current).as_ref());
      if !is_dir || (is_sym && !self.follow_symlinks) {
        if !is_dir && current == start_path && self.dirs.get(dir_id).is_some_and(|dw| dw.exists) {
          let mut events = Vec::new();
          self.on_directory_removed(dir_id, true, &mut events);
          self.dispatch_queue.extend(events);
        }
        self.sweep_missing_ancestors(&current);
        return;
      }
      if is_sym {
        return;
      }
      chain.push((parent_path.clone(), current));
      if let Some(&parent_id) = self.dir_by_path.get(&parent_path)
        && self.dirs[parent_id].nested_watching
      {
        break;
      }
      current = parent_path;
    }

    for (parent_path, child_path) in chain.into_iter().rev() {
      let Some(&parent_id) = self.dir_by_path.get(&parent_path) else {
        return;
      };
      let mut events = Vec::new();
      self.sync_subdirectory(
        parent_id,
        &child_path,
        SystemTime::UNIX_EPOCH,
        None,
        None,
        true,
        &mut events,
      );
    }
  }

  pub(crate) fn suppress_masked_attach_removals(&mut self) {
    if self.logical_missing.is_empty() {
      return;
    }
    let subs = &self.subs;
    let logical_missing = &self.logical_missing;
    let logical_missing_norms = &self.logical_missing_by_norm;
    self.attach_notices.retain(|notice| {
      if !matches!(notice.kind, ChangeKind::Unlink | ChangeKind::UnlinkDir) {
        return true;
      }
      let Some(sub) = subs.get(notice.sub_id) else {
        return true;
      };
      match &sub.consumer {
        SubConsumer::ExternalEntry { logical, .. } => !logical_missing.contains_key(logical),
        SubConsumer::ExternalDir { logical, .. } => {
          !logical_missing_norms.contains_key(&logical.normalized_dir())
        }
        SubConsumer::NestedChild { .. }
        | SubConsumer::ParentGuard { .. }
        | SubConsumer::SymlinkFileTarget { .. } => true,
      }
    });
  }

  pub(crate) fn recover_absent_readable_dirs(&mut self) {
    let candidates: Vec<DirId> = self
      .dirs
      .iter()
      .filter(|(_, dw)| {
        !dw.exists
          && probe_directory(os_dir_path(&dw.path).as_ref()).0
          && std::fs::read_dir(os_dir_path(&dw.path).as_ref()).is_ok()
      })
      .map(|(id, _)| id)
      .collect();
    if candidates.is_empty() {
      return;
    }
    let recovered: FxHashSet<DirId> = candidates.iter().copied().collect();
    for dir_id in candidates {
      self.recover_directory(dir_id, current_time());
    }
    let subs = &self.subs;
    self.attach_notices.retain(|notice| match notice.kind {
      ChangeKind::UnlinkDir => subs
        .get(notice.sub_id)
        .is_none_or(|sub| !recovered.contains(&sub.dir)),
      ChangeKind::Unlink => {
        subs
          .get(notice.sub_id)
          .is_none_or(|sub| !recovered.contains(&sub.dir))
          || probe_entry_presence(&notice.item) == PathPresence::Missing
      }
      ChangeKind::Change | ChangeKind::Add | ChangeKind::AddDir => true,
    });
  }
}
