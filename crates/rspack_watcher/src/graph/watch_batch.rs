use std::{sync::Arc, time::SystemTime};

use rspack_paths::{AssertUtf8, InternedPath, Utf8PathBuf as PathBuf};
use rspack_util::{
  fx_hash::FxHashSet,
  time::{current_time, system_time_to_millis},
};
use tokio::sync::oneshot;

use super::{
  dir_node::DirNode,
  engine::{ActiveWatchBatch, WatcherEngine},
  messages::{EngineMsg, ResolvedWatchItem},
  types::{
    ChangeKind, DirId, ExternalEntryKind, LogicalKind, LogicalSub, ResolvedTargets, SubConsumer,
  },
};
use crate::{
  IgnoredMatcher,
  paths::{LogicalPath, LogicalPathMap, os_dir_path},
  time::probe_directory,
};

pub(crate) fn absolutize(base_dir: &mut Option<PathBuf>, path: InternedPath) -> LogicalPath {
  if path.is_absolute() {
    return LogicalPath::new(path);
  }
  let dir = base_dir.get_or_insert_with(|| {
    std::env::current_dir().map_or_else(|_| PathBuf::new(), AssertUtf8::assert_utf8)
  });
  LogicalPath::new(InternedPath::from(dir.join(path.as_path())))
}

pub(crate) async fn resolve_item_targets(
  kind: LogicalKind,
  logical: &LogicalPath,
  _follow_symlinks: bool,
  ignored: &IgnoredMatcher,
) -> Option<ResolvedTargets> {
  if !ignored.is_none() && ignored.is_ignored(logical.as_str()).await {
    return None;
  }
  let target = if kind == LogicalKind::Directory {
    logical.normalized_dir()
  } else {
    logical.as_interned().clone()
  };
  Some(ResolvedTargets {
    target: Some(target),
    hops: Vec::new(),
  })
}

impl WatcherEngine {
  pub(crate) fn start_watch_batch(
    &mut self,
    files: (Vec<InternedPath>, Vec<InternedPath>),
    directories: (Vec<InternedPath>, Vec<InternedPath>),
    missing: (Vec<InternedPath>, Vec<InternedPath>),
    start_time: SystemTime,
    done: oneshot::Sender<()>,
  ) {
    let start_ms = system_time_to_millis(start_time);
    let mut base_dir = None;
    let mut deferred_close = Vec::new();

    Self::take_removed_logical(
      &mut self.logical_files,
      &files.1,
      &mut base_dir,
      &mut deferred_close,
    );
    Self::take_removed_logical(
      &mut self.logical_missing,
      &missing.1,
      &mut base_dir,
      &mut deferred_close,
    );
    Self::take_removed_logical(
      &mut self.logical_dirs,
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
    let pure_removal = add_files.is_empty() && add_dirs.is_empty() && add_missing.is_empty();

    if !self.ignored.is_async() || pure_removal {
      self.begin_batch_scan_coalescing();
      let mut added_missing_norms = FxHashSet::default();
      for logical in add_files {
        if let Some(resolved) = self.resolve_sync(LogicalKind::File, &logical) {
          self.attach_resolved_item(LogicalKind::File, logical, resolved, start_ms, false);
        }
      }
      for logical in add_dirs {
        if let Some(resolved) = self.resolve_sync(LogicalKind::Directory, &logical) {
          self.attach_resolved_item(LogicalKind::Directory, logical, resolved, start_ms, false);
        }
      }
      for logical in add_missing {
        if let Some(resolved) = self.resolve_sync(LogicalKind::Missing, &logical) {
          added_missing_norms.insert(logical.normalized_dir());
          self.attach_resolved_item(LogicalKind::Missing, logical, resolved, start_ms, false);
        }
      }
      self.suppress_masked_attach_removals(&added_missing_norms);
      self.finish_watch_removals(deferred_close);
      self.recover_absent_readable_dirs();
      self.flush_deferred_batch_scans();
      let events = self.drain_dispatch();
      self.emit_resolved_if_any(events);
      self.waiting_watch_dones.push(done);
      return;
    }

    let batch_id = self.next_batch_id;
    self.next_batch_id += 1;
    self.active_watch_batch = Some(ActiveWatchBatch {
      batch_id,
      start_ms,
      deferred_close,
      added_missing: Vec::new(),
    });

    let tx = self.engine_tx.clone();
    let ignored = Arc::clone(&self.ignored);
    let follow_symlinks = self.follow_symlinks;
    tokio::spawn(async move {
      let stream_kind = |kind: LogicalKind, list: Vec<LogicalPath>| {
        let tx = &tx;
        let ignored = &ignored;
        async move {
          for logical in list {
            if let Some(resolved) =
              resolve_item_targets(kind, &logical, follow_symlinks, ignored).await
            {
              tx.send(EngineMsg::WatchItemReady {
                batch_id,
                item: ResolvedWatchItem {
                  kind,
                  logical,
                  resolved,
                },
              });
            }
          }
        }
      };
      stream_kind(LogicalKind::File, add_files).await;
      stream_kind(LogicalKind::Directory, add_dirs).await;
      stream_kind(LogicalKind::Missing, add_missing).await;
      tx.send(EngineMsg::WatchBatchDone { batch_id, done });
    });
  }

  pub(crate) fn on_watch_item_ready(&mut self, batch_id: u64, item: ResolvedWatchItem) {
    let Some(batch) = self.active_watch_batch.as_mut() else {
      return;
    };
    if batch.batch_id != batch_id {
      return;
    }
    let start_ms = batch.start_ms;
    if item.kind == LogicalKind::Missing {
      batch.added_missing.push(item.logical.clone());
    }
    self.attach_resolved_item(item.kind, item.logical, item.resolved, start_ms, false);
    let events = self.drain_dispatch();
    self.emit_resolved_if_any(events);
  }

  pub(crate) fn on_watch_batch_done(&mut self, batch_id: u64, done: oneshot::Sender<()>) {
    let Some(batch) = self.active_watch_batch.take() else {
      let _ = done.send(());
      return;
    };
    if batch.batch_id != batch_id {
      self.active_watch_batch = Some(batch);
      let _ = done.send(());
      return;
    }
    let missing_norms: FxHashSet<_> = batch
      .added_missing
      .iter()
      .map(LogicalPath::normalized_dir)
      .collect();
    self.suppress_masked_attach_removals(&missing_norms);
    self.finish_watch_removals(batch.deferred_close);
    self.recover_absent_readable_dirs();
    let events = self.drain_dispatch();
    self.emit_resolved_if_any(events);
    self.waiting_watch_dones.push(done);
  }

  pub(crate) fn take_removed_logical(
    map: &mut LogicalPathMap<LogicalSub>,
    removed: &[InternedPath],
    base_dir: &mut Option<PathBuf>,
    out: &mut Vec<LogicalSub>,
  ) {
    for path in removed {
      let logical = absolutize(base_dir, path.clone());
      if let Some(sub) = map.remove(&logical) {
        out.push(sub);
      }
    }
  }

  fn resolve_sync(&self, kind: LogicalKind, logical: &LogicalPath) -> Option<ResolvedTargets> {
    if self.ignored.is_ignored_sync(logical.as_str()) == Some(true) {
      return None;
    }
    let target = if kind == LogicalKind::Directory {
      logical.normalized_dir()
    } else {
      logical.as_interned().clone()
    };
    Some(ResolvedTargets {
      target: Some(target),
      hops: Vec::new(),
    })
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
    let mut lsub = LogicalSub::default();
    match kind {
      LogicalKind::File | LogicalKind::Missing => {
        let entry_kind = if kind == LogicalKind::File {
          ExternalEntryKind::File
        } else {
          ExternalEntryKind::Missing
        };
        if let Some(target) = resolved.target {
          if kind == LogicalKind::Missing && probe_directory(os_dir_path(&target).as_ref()).0 {
            lsub.missing_dir_sub = Some(self.watch_dir(
              &target,
              start_ms,
              u32::MAX,
              SubConsumer::MissingDir {
                logical: logical.clone(),
              },
              false,
            ));
          }
          if let Some(owner) = DirNode::owner_path(&target) {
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
          let parent_missing = DirNode::owner_path(&target)
            .and_then(|p| self.dir_by_path.get(&p).copied())
            .is_some_and(|pid| self.dirs[pid].has_missing_sub(&target, &self.subs));
          lsub.target_sub = Some(self.watch_dir(
            &target,
            start_ms,
            u32::MAX,
            SubConsumer::ExternalDir {
              logical: logical.clone(),
              suppress_initial_missing: false,
            },
            parent_missing,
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
    self.logical_map_mut(kind).insert(logical, lsub);
  }

  pub(crate) fn finish_watch_removals(&mut self, deferred: Vec<LogicalSub>) {
    for lsub in deferred {
      if let Some(target_sub) = lsub.target_sub
        && let Some(sub) = self.subs.get(target_sub)
        && matches!(sub.consumer, SubConsumer::ExternalDir { .. })
      {
        let dir_id = sub.dir;
        self.demote_dir_to_active_ancestor(dir_id);
      }
      if let Some(sub) = lsub.target_sub {
        self.close_sub(sub);
      }
      if let Some(sub) = lsub.missing_dir_sub {
        self.close_sub(sub);
      }
      for hop in lsub.hop_subs {
        self.close_sub(hop);
      }
    }
  }

  /// Preserves child `DirNode` state (including `last_removal`) when an explicit
  /// child directory subscription is replaced by an ancestor context subscription.
  fn demote_dir_to_active_ancestor(&mut self, dir_id: DirId) {
    let Some(start_path) = self.dirs.get(dir_id).map(|d| d.path.clone()) else {
      return;
    };
    let mut chain = Vec::new();
    let mut current = start_path.clone();
    loop {
      let Some(parent_path) = DirNode::owner_path(&current) else {
        return;
      };
      if !self.ignored.is_none() && self.ignored.is_ignored_sync(current.as_str()) == Some(true) {
        return;
      }
      let (is_dir, is_sym, _) = probe_directory(os_dir_path(&current).as_ref());
      if !is_dir || (is_sym && !self.follow_symlinks) {
        if !is_dir && current == start_path && self.dirs.get(dir_id).is_some_and(|dw| dw.exists) {
          let mut events = Vec::new();
          let mut effects = Vec::new();
          if let Some(dw) = self.dirs.get_mut(dir_id) {
            dw.on_directory_removed(true, &mut events, &mut effects);
          }
          self.dispatch_queue.extend(events);
          self.apply_effects(effects);
        }
        self.sweep_missing_ancestors(&current);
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
      let mut effects = Vec::new();
      if let Some(parent_dw) = self.dirs.get_mut(parent_id) {
        parent_dw.set_directory(
          &child_path,
          SystemTime::UNIX_EPOCH,
          None,
          None,
          true,
          &mut events,
          &mut effects,
        );
      }
      self.apply_effects(effects);
    }
  }

  pub(crate) fn suppress_masked_attach_removals(
    &mut self,
    missing_norms: &FxHashSet<InternedPath>,
  ) {
    if missing_norms.is_empty() {
      return;
    }
    let subs = &self.subs;
    let logical_missing = &self.logical_missing;
    self.attach_notices.retain(|notice| {
      if !matches!(notice.kind, ChangeKind::Unlink | ChangeKind::UnlinkDir) {
        return true;
      }
      let Some(sub) = subs.get(notice.sub_id) else {
        return true;
      };
      match &sub.consumer {
        SubConsumer::ExternalEntry { logical, .. } | SubConsumer::ExternalDir { logical, .. } => {
          !logical_missing.contains_key(logical)
            && !missing_norms.contains(&logical.normalized_dir())
        }
        _ => true,
      }
    });
  }

  pub(crate) fn recover_absent_readable_dirs(&mut self) {
    let candidates: Vec<DirId> = self
      .dirs
      .iter()
      .filter(|(_, dw)| {
        !dw.exists
          && dw.os_watch.is_none()
          && probe_directory(os_dir_path(&dw.path).as_ref()).0
          && std::fs::read_dir(os_dir_path(&dw.path).as_ref()).is_ok()
      })
      .map(|(id, _)| id)
      .collect();
    for dir_id in candidates {
      self.recover_directory(dir_id, current_time());
    }
  }
}
