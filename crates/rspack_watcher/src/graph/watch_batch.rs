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
  rebind::{LinkTargetState, build_resolved_targets_sync, resolve_with_link_state},
  types::{
    ChangeKind, DirId, ExternalEntryKind, LiveStatFlags, LogicalKind, LogicalSub, ResolvedTargets,
    SubConsumer,
  },
};
use crate::{
  FsEventKind, IgnoredMatcher,
  link_resolver::LinkResolver,
  paths::{LogicalPath, LogicalPathMap, normalize_dir_path, os_dir_path},
  scan::state::ScanMode,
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
  follow_symlinks: bool,
  ignored: &IgnoredMatcher,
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
    });
  }
  let is_dir = kind == LogicalKind::Directory;
  Some(resolve_with_link_state(logical.clone(), is_dir, ignored).await)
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
    let retained_rebinds = self.collect_retained_symlink_rebinds();
    let pure_removal = add_files.is_empty()
      && add_dirs.is_empty()
      && add_missing.is_empty()
      && retained_rebinds.is_empty();

    if !self.ignored.is_async() || pure_removal {
      let prev_auto_pump = self.scan_scheduler.is_auto_pump();
      self.scan_scheduler.set_auto_pump(false);
      let mut resolver = self.follow_symlinks.then(LinkResolver::default);
      let mut added_missing_norms = FxHashSet::default();
      for logical in add_files {
        if let Some(resolved) = self.resolve_sync(LogicalKind::File, &logical, resolver.as_mut()) {
          self.attach_resolved_item(LogicalKind::File, logical, resolved, start_ms, false);
        }
      }
      for logical in add_dirs {
        if let Some(resolved) =
          self.resolve_sync(LogicalKind::Directory, &logical, resolver.as_mut())
        {
          self.attach_resolved_item(LogicalKind::Directory, logical, resolved, start_ms, false);
        }
      }
      for logical in add_missing {
        if let Some(resolved) = self.resolve_sync(LogicalKind::Missing, &logical, resolver.as_mut())
        {
          added_missing_norms.insert(logical.normalized_dir());
          self.attach_resolved_item(LogicalKind::Missing, logical, resolved, start_ms, false);
        }
      }
      for (kind, logical) in retained_rebinds {
        if let Some(resolved) = self.resolve_sync(kind, &logical, resolver.as_mut())
          && let Some(existing) = self.logical_map(kind).get(&logical).cloned()
        {
          self.apply_rebind_resolved(kind, logical, existing, resolved, false);
        }
      }
      self.suppress_masked_attach_removals(&added_missing_norms);
      self.finish_watch_removals(deferred_close);
      self.recover_absent_readable_dirs();
      let queued = self.scan_scheduler.take_queued();
      self.scan_scheduler.set_auto_pump(prev_auto_pump);
      for mut req in queued {
        if let Some(dw) = self.dirs.get_mut(req.dir_id) {
          dw.scan.cancel();
          if dw.scan.is_initial() {
            req.mode = ScanMode::Initial;
          }
          req.scan_id = dw.scan.begin();
          req.nested_watching = dw.nested_watching;
          req.watched_entries = dw.watched_entry_paths();
          req.real_chain = dw.real_chain.clone();
          self.scan_scheduler.enqueue(req);
        }
      }
      let events = self.drain_dispatch();
      self.emit_resolved_if_any(events);
      self.waiting_watch_dones.push(done);
      return;
    }

    let async_rebinds: Vec<(LogicalKind, LogicalPath, u64)> = retained_rebinds
      .into_iter()
      .filter_map(|(kind, logical)| {
        let seq = self.bump_rebind_seq(kind, &logical)?;
        Some((kind, logical, seq))
      })
      .collect();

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
      for (kind, logical, seq) in async_rebinds {
        let resolved =
          resolve_with_link_state(logical.clone(), kind == LogicalKind::Directory, &ignored).await;
        tx.send(EngineMsg::LogicalRebindDone {
          kind,
          logical,
          seq,
          resolved,
          notify_on_change: false,
        });
      }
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
      });
    };

    let is_dir = kind == LogicalKind::Directory;
    let resolved = resolver.resolve(logical.as_interned());
    let unreachable = matches!(
      LinkTargetState::classify(logical, &resolved, is_dir),
      Some(LinkTargetState::Unreachable)
    );
    Some(build_resolved_targets_sync(
      logical,
      is_dir,
      &resolved,
      unreachable,
      |p| self.ignored.is_ignored_sync(p) == Some(true),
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
    self.run_cycle_gc_if_needed();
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

  pub(crate) fn has_pending_injected_work(&self) -> bool {
    self.injected_in_flight
      || self.injected_in_flight_stats > 0
      || self.dirs.values().any(|dw| {
        dw.active_stats
          .values()
          .any(|(again, flags)| *again && flags.injected)
      })
  }

  pub(crate) fn handle_trigger_injected(&mut self, path: InternedPath, kind: FsEventKind) {
    self.pending_injected.push_back((path, kind));
    self.pump_next_injected();
  }

  pub(crate) fn pump_next_injected(&mut self) {
    while !self.closed && !self.has_pending_injected_work() {
      let Some((path, kind)) = self.pending_injected.pop_front() else {
        break;
      };
      if !self.follow_symlinks && self.ignored.is_none() {
        self.inject_path_event(&path, kind, true, false);
        continue;
      }
      self.injected_in_flight = true;
      let path_arg = path.clone();
      let tx = self.engine_tx.clone();
      let ignored = Arc::clone(&self.ignored);
      let follow_symlinks = self.follow_symlinks;
      tokio::spawn(async move {
        if !ignored.is_none() && ignored.is_ignored(path_arg.as_str()).await {
          tx.send(EngineMsg::InjectedResolved {
            path,
            physical: None,
            kind,
            ignored: true,
          });
          return;
        }
        let physical = if follow_symlinks {
          let resolved = tokio::task::spawn_blocking(move || {
            let resolved = LinkResolver::default().resolve(&path_arg);
            (resolved[0] != path_arg).then(|| resolved[0].clone())
          })
          .await
          .unwrap_or(None);
          match resolved {
            Some(real_path)
              if !(!ignored.is_none() && ignored.is_ignored(real_path.as_str()).await) =>
            {
              Some(real_path)
            }
            _ => None,
          }
        } else {
          None
        };
        tx.send(EngineMsg::InjectedResolved {
          path,
          physical,
          kind,
          ignored: false,
        });
      });
      break;
    }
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

  pub(crate) fn inject_path_event(
    &mut self,
    path: &InternedPath,
    kind: FsEventKind,
    injected: bool,
    suppress_dir_events: bool,
  ) {
    let appeared = kind == FsEventKind::Create;
    let explicit_remove = kind == FsEventKind::Remove;
    let norm = normalize_dir_path(path);
    if let Some(owner_path) = DirNode::owner_path(path) {
      if let Some(&dir_id) = self.dir_by_path.get(&owner_path) {
        self.request_live_entry_stat_with_flags(
          dir_id,
          path.clone(),
          LiveStatFlags {
            appeared,
            explicit_remove,
            injected,
            suppress_dir_events,
          },
        );
      } else if injected && !suppress_dir_events {
        if let Some(&dir_id) = self.dir_by_path.get(&norm) {
          if self
            .dirs
            .get(dir_id)
            .is_some_and(|dw| dw.exists && dw.nested_watching)
          {
            let change_kind = if appeared {
              ChangeKind::AddDir
            } else {
              ChangeKind::Change
            };
            self
              .dispatch_queue
              .push_back(super::types::DirEvent::DirChanged {
                dir: dir_id,
                item: norm.clone(),
                safe_time: current_time(),
                initial: false,
                kind: change_kind,
              });
          }
        } else {
          let mut cursor = owner_path.ancestors().skip(1);
          for ancestor in &mut cursor {
            let ancestor_norm = normalize_dir_path(&InternedPath::from(ancestor));
            if let Some(&ancestor_id) = self.dir_by_path.get(&ancestor_norm)
              && self
                .dirs
                .get(ancestor_id)
                .is_some_and(|dw| dw.exists && dw.nested_watching)
            {
              let change_kind = if explicit_remove || !os_dir_path(path).exists() {
                super::types::ChangeKind::Unlink
              } else {
                super::types::ChangeKind::Change
              };
              self
                .dispatch_queue
                .push_back(super::types::DirEvent::DirChanged {
                  dir: ancestor_id,
                  item: path.clone(),
                  safe_time: current_time(),
                  initial: false,
                  kind: change_kind,
                });
              break;
            }
          }
        }
      }
    }
    if kind == FsEventKind::Remove
      && let Some(&dir_id) = self.dir_by_path.get(&norm)
    {
      self.schedule_scan(dir_id, ScanMode::Incremental);
    }
  }
}
