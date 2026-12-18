use std::{
  io::ErrorKind,
  sync::Arc,
  time::SystemTime,
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Component, Utf8PathBuf as PathBuf};
use rspack_util::{
  fx_hash::FxHashSet,
  time::{current_time, system_time_to_millis},
};
use smallvec::SmallVec;
use tokio::sync::oneshot;

use super::{
  dir_node::DirNode,
  dispatch::filter_resolved_targets,
  engine::{ActiveWatchBatch, WatcherEngine},
  messages::{EngineMsg, ResolvedWatchItem},
  types::{
    ChangeKind, DirId, ExternalEntryKind, LiveStatFlags, LogicalKind, LogicalSub, ResolvedTargets,
    SubConsumer, SubId,
  },
};
use crate::{
  FsEventKind, IgnoredMatcher,
  link_resolver::LinkResolver,
  paths::{LogicalPath, LogicalPathMap, normalize_dir_path, os_dir_path},
  scan::state::ScanMode,
  time::probe_directory,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileLinkState {
  Present,
  Missing,
  Unreachable,
}

impl FileLinkState {
  pub(crate) fn classify(logical: &LogicalPath, resolved: &[InternedPath]) -> Option<Self> {
    let link = logical.as_path();
    let error = match link.metadata() {
      Ok(meta) => return meta.is_file().then_some(Self::Present),
      Err(err) => err.kind(),
    };
    let (target, hops) = resolved.split_first()?;
    if hops.is_empty() {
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
      unreachable: false,
    });
  }
  let is_dir = kind == LogicalKind::Directory;
  let path = logical.as_interned().clone();
  let logical_clone = logical.clone();
  let (resolved, link_state) = tokio::task::spawn_blocking(move || {
    let resolved = LinkResolver::default().resolve(&path);
    let state = if is_dir {
      None
    } else {
      FileLinkState::classify(&logical_clone, &resolved)
    };
    (resolved, state)
  })
  .await
  .ok()?;

  let mut targets = filter_resolved_targets(logical, is_dir, &resolved, ignored).await;
  if matches!(link_state, Some(FileLinkState::Unreachable)) {
    targets.target = None;
    targets.unreachable = true;
  }
  Some(targets)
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

    Self::take_removed_logical(&mut self.logical_files, &files.1, &mut base_dir, &mut deferred_close);
    Self::take_removed_logical(&mut self.logical_missing, &missing.1, &mut base_dir, &mut deferred_close);
    Self::take_removed_logical(&mut self.logical_dirs, &directories.1, &mut base_dir, &mut deferred_close);

    let add_files: Vec<_> = files.0.into_iter().map(|p| absolutize(&mut base_dir, p)).collect();
    let add_dirs: Vec<_> = directories.0.into_iter().map(|p| absolutize(&mut base_dir, p)).collect();
    let add_missing: Vec<_> = missing.0.into_iter().map(|p| absolutize(&mut base_dir, p)).collect();

    if !self.ignored.is_async() {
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
        if let Some(resolved) =
          self.resolve_sync(LogicalKind::Missing, &logical, resolver.as_mut())
        {
          added_missing_norms.insert(logical.normalized_dir());
          self.attach_resolved_item(LogicalKind::Missing, logical, resolved, start_ms, false);
        }
      }
      self.suppress_masked_attach_removals(&added_missing_norms);
      self.finish_watch_removals(deferred_close);
      let events = self.drain_dispatch();
      self.emit_resolved_if_any(events);
      self.waiting_watch_dones.push(done);
      self.flush_waiting_watch_dones();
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
    let _ = self.event_source.flush_plan();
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
    let events = self.drain_dispatch();
    self.emit_resolved_if_any(events);
    self.waiting_watch_dones.push(done);
    self.flush_waiting_watch_dones();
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
        unreachable: false,
      });
    };

    let is_dir = kind == LogicalKind::Directory;
    let resolved = resolver.resolve(logical.as_interned());
    let unreachable = !is_dir
      && matches!(
        FileLinkState::classify(logical, &resolved),
        Some(FileLinkState::Unreachable)
      );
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
      let accepted = inner_norm == accepted_logical
        || self.ignored.is_ignored_sync(inner_norm.as_str()) != Some(true);
      if accepted {
        if idx == 0 {
          target = Some(inner_norm);
        } else {
          hops.push(inner_norm);
        }
      }
    }
    Some(ResolvedTargets {
      target,
      hops,
      unreachable,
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
    self.run_cycle_gc_if_needed();
    let _ = self.event_source.flush_plan();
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
        if !is_dir
          && current == start_path
          && self.dirs.get(dir_id).is_some_and(|dw| dw.exists)
        {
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

  pub(crate) fn suppress_masked_attach_removals(&mut self, missing_norms: &FxHashSet<InternedPath>) {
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
        SubConsumer::ExternalEntry { logical, .. }
        | SubConsumer::ExternalDir { logical, .. } => {
          !logical_missing.contains_key(logical)
            && !missing_norms.contains(&logical.normalized_dir())
        }
        _ => true,
      }
    });
  }

  pub(crate) fn rebind_logical(
    &mut self,
    kind: LogicalKind,
    logical: LogicalPath,
    seq: u64,
    resolved: ResolvedTargets,
  ) {
    let Some(existing) = self.logical_map(kind).get(&logical).cloned() else {
      return;
    };
    if existing.rebind_seq != seq {
      return;
    }

    let mut old_subs_to_close: SmallVec<[SubId; 4]> = SmallVec::new();
    let entry_kind = match kind {
      LogicalKind::File => Some(ExternalEntryKind::File),
      LogicalKind::Missing => Some(ExternalEntryKind::Missing),
      LogicalKind::Directory => None,
    };

    if let Some(old_missing_dir) = existing.missing_dir_sub {
      old_subs_to_close.push(old_missing_dir);
    }
    let mut next_target_sub = None;
    let mut next_missing_dir_sub = None;
    if let Some(new_target) = resolved.target {
      if kind == LogicalKind::Missing && probe_directory(os_dir_path(&new_target).as_ref()).0 {
        next_missing_dir_sub = Some(self.watch_dir(
          &new_target,
          rspack_util::time::current_time(),
          u32::MAX,
          SubConsumer::MissingDir {
            logical: logical.clone(),
          },
          false,
        ));
      }
      let reused = existing.target_sub.and_then(|sub_id| {
        let sub = self.subs.get(sub_id)?;
        let matches = match (&sub.target, entry_kind) {
          (crate::graph::SubTarget::Entry(e), Some(_)) => e == &new_target,
          (crate::graph::SubTarget::SelfDir { .. }, None) => {
            self.dirs.get(sub.dir).is_some_and(|d| d.path == new_target)
          }
          _ => false,
        };
        matches.then_some(sub_id)
      });
      if let Some(sub_id) = reused {
        next_target_sub = Some(sub_id);
      } else {
        if let Some(old_id) = existing.target_sub {
          old_subs_to_close.push(old_id);
        }
        next_target_sub = match entry_kind {
          Some(ek) => DirNode::owner_path(&new_target).map(|owner| {
            self.watch_entry(
              &owner,
              new_target,
              rspack_util::time::current_time(),
              SubConsumer::ExternalEntry {
                kind: ek,
                logical: logical.clone(),
                suppress_initial_missing: kind == LogicalKind::File,
              },
            )
          }),
          None => Some(self.watch_dir(
            &new_target,
            rspack_util::time::current_time(),
            u32::MAX,
            SubConsumer::ExternalDir {
              logical: logical.clone(),
              suppress_initial_missing: true,
            },
            false,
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
    let mut kept_old_hops = FxHashSet::default();
    for hop in resolved.hops {
      let reused = existing.hop_subs.iter().copied().find(|&sub_id| {
        self
          .subs
          .get(sub_id)
          .is_some_and(|s| matches!(&s.target, crate::graph::SubTarget::Entry(e) if e == &hop))
      });
      if let Some(sub_id) = reused {
        kept_old_hops.insert(sub_id);
        next_hops.push(sub_id);
      } else if let Some(owner) = DirNode::owner_path(&hop) {
        next_hops.push(self.watch_entry(
          &owner,
          hop,
          rspack_util::time::current_time(),
          SubConsumer::ExternalEntry {
            kind: hop_kind,
            logical: logical.clone(),
            suppress_initial_missing: false,
          },
        ));
      }
    }
    for old_hop in existing.hop_subs {
      if !kept_old_hops.contains(&old_hop) {
        old_subs_to_close.push(old_hop);
      }
    }

    if let Some(slot) = self.logical_map_mut(kind).get_mut(&logical) {
      slot.target_sub = next_target_sub;
      slot.hop_subs = next_hops;
      slot.missing_dir_sub = next_missing_dir_sub;
    }

    for sub_id in old_subs_to_close {
      self.close_sub(sub_id);
    }
    self.run_cycle_gc_if_needed();
    let _ = self.event_source.flush_plan();
    let events = self.drain_dispatch();
    self.emit_resolved_if_any(events);
  }

  pub(crate) fn handle_trigger_injected(&mut self, path: InternedPath, kind: FsEventKind) {
    if !self.follow_symlinks && self.ignored.is_none() {
      self.inject_path_event(&path, kind, true, false);
      return;
    }
    let path_arg = path.clone();
    let tx = self.engine_tx.clone();
    let ignored = Arc::clone(&self.ignored);
    let follow_symlinks = self.follow_symlinks;
    tokio::spawn(async move {
      if !ignored.is_none() && ignored.is_ignored(path_arg.as_str()).await {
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
          Some(real_path) if !(!ignored.is_none() && ignored.is_ignored(real_path.as_str()).await) => {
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
      });
    });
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
            self.dispatch_queue.push_back(super::types::DirEvent::DirChanged {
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
    let norm = normalize_dir_path(path);
    if kind == FsEventKind::Remove
      && let Some(&dir_id) = self.dir_by_path.get(&norm)
    {
      self.schedule_scan(dir_id, ScanMode::Incremental);
    }
  }
}
