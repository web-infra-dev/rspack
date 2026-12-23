use std::{sync::Arc, time::SystemTime};

use rspack_paths::{AssertUtf8, InternedPath, InternedPathSet, Utf8PathBuf as PathBuf};
use rspack_util::{
  fx_hash::FxHashSet,
  time::{current_time, system_time_to_millis},
};
use tokio::sync::oneshot;

use super::{
  dir_node::DirNode,
  engine::{ActiveWatchBatch, AttachNotice, DeferredWatchRemovals, WatcherEngine},
  messages::{EngineMsg, ResolvedWatchItem},
  types::{
    ChangeKind, DirId, ExternalEntryKind, LogicalEntry, LogicalKind, LogicalSub, ResolvedTargets,
    SubConsumer, SubTarget,
  },
};
use crate::{
  IgnoredMatcher, ResolvedEvents,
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
  ) -> Option<ResolvedEvents> {
    let start_ms = system_time_to_millis(start_time);
    let mut base_dir = None;
    let mut deferred_close = DeferredWatchRemovals::default();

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
    let pure_removal = add_files.is_empty() && add_dirs.is_empty() && add_missing.is_empty();
    let demote_ignore_candidates = if self.ignored.is_async() {
      self.collect_demote_ignore_candidates(&deferred_close.dirs, &add_dirs)
    } else {
      Vec::new()
    };

    if !self.ignored.is_async() || (pure_removal && demote_ignore_candidates.is_empty()) {
      self.begin_batch_scan_coalescing();
      self.recover_absent_readable_dirs();
      for logical in add_files {
        if let Some(resolved) = self.resolve_sync(LogicalKind::File, &logical) {
          self.attach_resolved_item(
            LogicalKind::File,
            logical,
            resolved,
            start_ms,
            false,
            &mut deferred_close.entries,
          );
        }
      }
      for logical in add_dirs {
        if let Some(resolved) = self.resolve_sync(LogicalKind::Directory, &logical) {
          self.attach_resolved_item(
            LogicalKind::Directory,
            logical,
            resolved,
            start_ms,
            false,
            &mut deferred_close.entries,
          );
        }
      }
      for logical in add_missing {
        if let Some(resolved) = self.resolve_sync(LogicalKind::Missing, &logical) {
          self.attach_resolved_item(
            LogicalKind::Missing,
            logical,
            resolved,
            start_ms,
            false,
            &mut deferred_close.entries,
          );
        }
      }
      self.finish_watch_removals(deferred_close, &InternedPathSet::default());
      self.recover_absent_readable_dirs();
      let events = self.drain_dispatch();
      self.waiting_watch_dones.push(done);
      return events;
    }

    self.begin_batch_scan_coalescing();
    self.recover_absent_readable_dirs();
    let batch_id = self.next_batch_id;
    self.next_batch_id += 1;
    self.active_watch_batch = Some(ActiveWatchBatch {
      batch_id,
      start_ms,
      deferred_close,
      deferred_initial_missing: Vec::new(),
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
      let mut ignored_demote_paths = InternedPathSet::default();
      for path in demote_ignore_candidates {
        if ignored.is_ignored(path.as_str()).await {
          ignored_demote_paths.insert(path);
        }
      }
      tx.send(EngineMsg::WatchBatchDone {
        batch_id,
        ignored_demote_paths,
        done,
      });
    });
    None
  }

  pub(crate) fn on_watch_item_ready(&mut self, batch_id: u64, item: ResolvedWatchItem) {
    let (start_ms, mut deferred_entries) = {
      let Some(batch) = self.active_watch_batch.as_mut() else {
        return;
      };
      if batch.batch_id != batch_id {
        return;
      }
      (
        batch.start_ms,
        std::mem::take(&mut batch.deferred_close.entries),
      )
    };
    self.attach_resolved_item(
      item.kind,
      item.logical,
      item.resolved,
      start_ms,
      false,
      &mut deferred_entries,
    );
    if let Some(batch) = self.active_watch_batch.as_mut()
      && batch.batch_id == batch_id
    {
      batch.deferred_close.entries = deferred_entries;
    }
  }

  pub(crate) fn on_watch_batch_done(
    &mut self,
    batch_id: u64,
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
    self.finish_watch_removals(batch.deferred_close, &ignored_demote_paths);
    self.recover_absent_readable_dirs();
    self.dispatch_queue.extend(batch.deferred_initial_missing);
    let events = self.drain_dispatch();
    self.waiting_watch_dones.push(done);
    events
  }

  fn set_logical_sub_detached(&mut self, sub: &LogicalSub, detached: bool) {
    for sub_id in sub
      .target_sub
      .into_iter()
      .chain(sub.hop_subs.iter().copied())
    {
      if let Some(entry) = self.subs.get_mut(sub_id) {
        entry.detached = detached;
      }
    }
  }

  fn sync_entry_sub_state(
    &mut self,
    sub: &LogicalSub,
    next_kind: ExternalEntryKind,
    next_start_time: u64,
    suppress_initial_missing: Option<bool>,
  ) {
    if let Some(sub_id) = sub.target_sub
      && let Some(entry) = self.subs.get_mut(sub_id)
    {
      entry.start_time = next_start_time;
      if let SubConsumer::ExternalEntry {
        kind,
        suppress_initial_missing: suppress,
        ..
      } = &mut entry.consumer
      {
        *kind = next_kind;
        if let Some(next_suppress) = suppress_initial_missing {
          *suppress = next_suppress;
        }
      }
    }
    for &hop_id in &sub.hop_subs {
      if let Some(hop) = self.subs.get_mut(hop_id) {
        hop.start_time = next_start_time;
      }
    }
  }

  fn add_logical_missing_norm(&mut self, logical: &LogicalPath) {
    self
      .logical_missing_by_norm
      .entry(logical.normalized_dir())
      .or_default()
      .push(logical.clone());
  }

  fn remove_logical_missing_norm(&mut self, logical: &LogicalPath) {
    let norm = logical.normalized_dir();
    if let Some(list) = self.logical_missing_by_norm.get_mut(&norm) {
      list.retain(|item| item != logical);
      if list.is_empty() {
        self.logical_missing_by_norm.remove(&norm);
      }
    }
  }

  pub(crate) fn take_removed_logical(
    &mut self,
    kind: LogicalKind,
    removed: &[InternedPath],
    base_dir: &mut Option<PathBuf>,
    out: &mut DeferredWatchRemovals,
  ) {
    for path in removed {
      let logical = absolutize(base_dir, path.clone());
      match kind {
        LogicalKind::Directory => {
          if let Some(sub) = self.logical_dirs.remove(&logical) {
            self.set_logical_sub_detached(&sub, true);
            out.dirs.push(sub);
          }
        }
        LogicalKind::File | LogicalKind::Missing => {
          let Some(entry) = self.logical_entries.get_mut(&logical) else {
            continue;
          };
          let changed = match kind {
            LogicalKind::File => entry.file_start_time.take().is_some(),
            LogicalKind::Missing => entry.missing_start_time.take().is_some(),
            LogicalKind::Directory => unreachable!(),
          };
          if !changed {
            continue;
          }
          let remaining = entry
            .entry_kind()
            .zip(entry.effective_start_time())
            .map(|(next_kind, next_start)| (next_kind, next_start, entry.sub.clone()));
          if kind == LogicalKind::Missing {
            self.remove_logical_missing_norm(&logical);
          }
          if let Some((next_kind, next_start, lsub)) = remaining {
            self.sync_entry_sub_state(&lsub, next_kind, next_start, None);
          } else if let Some(entry) = self.logical_entries.remove(&logical) {
            self.set_logical_sub_detached(&entry.sub, true);
            out.entries.insert(logical, entry.sub);
          }
        }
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

  fn try_reuse_entry_sub(
    &mut self,
    logical: &LogicalPath,
    entry_kind: ExternalEntryKind,
    resolved: &ResolvedTargets,
    start_ms: u64,
    suppress_initial_missing: bool,
    reusable_entries: &mut LogicalPathMap<LogicalSub>,
  ) -> Option<LogicalSub> {
    let can_reuse = reusable_entries.get(logical).is_some_and(|sub| {
      resolved.hops.is_empty()
        && sub.hop_subs.is_empty()
        && match (sub.target_sub, &resolved.target) {
          (Some(sub_id), Some(target)) => self.subs.get(sub_id).is_some_and(|s| {
            !s.closed && matches!(&s.target, SubTarget::Entry(existing) if existing == target)
          }),
          (None, None) => true,
          _ => false,
        }
    });
    if !can_reuse {
      return None;
    }
    let reused = reusable_entries.remove(logical)?;
    self.set_logical_sub_detached(&reused, false);
    self.sync_entry_sub_state(
      &reused,
      entry_kind,
      start_ms,
      Some(suppress_initial_missing),
    );
    if let Some(sub_id) = reused.target_sub {
      let target_dir_and_entry = self.subs.get(sub_id).and_then(|sub| match &sub.target {
        SubTarget::Entry(target) => Some((sub.dir, target.clone())),
        SubTarget::SelfDir { .. } => None,
      });
      if let Some((dir_id, target)) = target_dir_and_entry
        && let Some((notice_kind, safe_time)) = self.dirs.get(dir_id).and_then(|dw| {
          dw.check_reused_entry(
            &target,
            start_ms,
            true,
            entry_kind.has_missing(),
            suppress_initial_missing,
          )
        })
      {
        self.attach_notices.push(AttachNotice {
          sub_id,
          item: target,
          kind: notice_kind,
          safe_time,
        });
      }
    }
    Some(reused)
  }

  pub(crate) fn attach_resolved_item(
    &mut self,
    kind: LogicalKind,
    logical: LogicalPath,
    resolved: ResolvedTargets,
    start_ms: u64,
    suppress_initial_missing: bool,
    reusable_entries: &mut LogicalPathMap<LogicalSub>,
  ) {
    match kind {
      LogicalKind::File | LogicalKind::Missing => {
        if let Some(existing) = self.logical_entries.get_mut(&logical) {
          let changed = match kind {
            LogicalKind::File => {
              if existing.file_start_time.is_some() {
                false
              } else {
                existing.file_start_time = Some(start_ms);
                true
              }
            }
            LogicalKind::Missing => {
              if existing.missing_start_time.is_some() {
                false
              } else {
                existing.missing_start_time = Some(start_ms);
                true
              }
            }
            LogicalKind::Directory => unreachable!(),
          };
          if !changed {
            return;
          }
          let next_kind = existing
            .entry_kind()
            .expect("logical entry has at least one membership");
          let next_start = existing
            .effective_start_time()
            .expect("logical entry has at least one start time");
          let lsub = existing.sub.clone();
          if kind == LogicalKind::Missing {
            self.add_logical_missing_norm(&logical);
          }
          self.sync_entry_sub_state(&lsub, next_kind, next_start, None);
          if let Some(sub_id) = lsub.target_sub {
            let target_dir_and_entry = self.subs.get(sub_id).and_then(|sub| match &sub.target {
              SubTarget::Entry(target) => Some((sub.dir, target.clone())),
              SubTarget::SelfDir { .. } => None,
            });
            if let Some((dir_id, target)) = target_dir_and_entry
              && let Some((notice_kind, safe_time)) = self.dirs.get(dir_id).and_then(|dw| {
                dw.check_reused_entry(
                  &target,
                  start_ms,
                  false,
                  next_kind.has_missing(),
                  suppress_initial_missing,
                )
              })
            {
              self.attach_notices.push(AttachNotice {
                sub_id,
                item: target,
                kind: notice_kind,
                safe_time,
              });
            }
          }
          return;
        }

        let entry_kind = if kind == LogicalKind::File {
          ExternalEntryKind::File
        } else {
          ExternalEntryKind::Missing
        };
        let lsub = if let Some(reused) = self.try_reuse_entry_sub(
          &logical,
          entry_kind,
          &resolved,
          start_ms,
          suppress_initial_missing,
          reusable_entries,
        ) {
          reused
        } else {
          let mut lsub = LogicalSub::default();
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
          lsub
        };
        if kind == LogicalKind::Missing {
          self.add_logical_missing_norm(&logical);
        }
        self.logical_entries.insert(
          logical,
          LogicalEntry {
            file_start_time: (kind == LogicalKind::File).then_some(start_ms),
            missing_start_time: (kind == LogicalKind::Missing).then_some(start_ms),
            sub: lsub,
          },
        );
      }
      LogicalKind::Directory => {
        if self.logical_dirs.contains_key(&logical) {
          return;
        }
        let mut lsub = LogicalSub::default();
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
        self.logical_dirs.insert(logical, lsub);
      }
    }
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
    deferred: DeferredWatchRemovals,
    ignored_demote_paths: &InternedPathSet,
  ) {
    for lsub in deferred.dirs {
      if let Some(target_sub) = lsub.target_sub
        && let Some(sub) = self.subs.get(target_sub)
        && matches!(sub.consumer, SubConsumer::ExternalDir { .. })
      {
        let dir_id = sub.dir;
        self.demote_dir_to_active_ancestor(dir_id, ignored_demote_paths);
      }
      if let Some(sub) = lsub.target_sub {
        self.close_sub(sub);
      }
      for hop in lsub.hop_subs {
        self.close_sub(hop);
      }
    }
    for lsub in deferred.entries.into_values() {
      if let Some(sub) = lsub.target_sub {
        self.close_sub(sub);
      }
      for hop in lsub.hop_subs {
        self.close_sub(hop);
      }
    }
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
          || std::fs::symlink_metadata(os_dir_path(&notice.item).as_ref()).is_err()
      }
      _ => true,
    });
  }
}
