use std::{collections::VecDeque, sync::Arc};

use rspack_paths::{InternedPath, InternedPathMap};
use slotmap::SlotMap;
use tokio::sync::mpsc;

use super::{
  dir_node::{ChildDirState, DirNode, FileLinkTarget},
  messages::EngineMsg,
  symlink_scope::collect_unreachable_dirs,
  types::{
    ChangeKind, DirEvent, DirId, ExternalEntryKind, LogicalKind, LogicalSub, ScopeId, SubConsumer,
    SubId, SubTarget, Subscription,
  },
};
use crate::{
  EventBatch, FsEvent, FsEventKind, ResolvedEvents,
  directory_watcher::ScanMode,
  event_source::WatchEventSource,
  ignored::IgnoredMatcher,
  paths::LogicalPathMap,
  scan::{
    pipeline::{ScanRequest, spawn_entry_stat_job},
    scheduler::ScanScheduler,
  },
  time::probe_directory,
  watcher_manager::{normalize_dir_path, os_dir_path},
};

pub(crate) struct AttachNotice {
  pub(crate) sub_id: SubId,
  pub(crate) item: InternedPath,
  pub(crate) kind: ChangeKind,
  pub(crate) is_dir: bool,
  pub(crate) safe_time: u64,
}

pub(crate) struct ActiveWatchBatch {
  pub(crate) batch_id: u64,
  pub(crate) start_ms: u64,
  pub(crate) prev_files: LogicalPathMap<LogicalSub>,
  pub(crate) prev_dirs: LogicalPathMap<LogicalSub>,
  pub(crate) prev_missing: LogicalPathMap<LogicalSub>,
  pub(crate) aggregate_handler: Box<dyn crate::EventAggregateHandler + Send>,
  pub(crate) event_handler: Box<dyn crate::EventHandler + Send>,
}

/// Single-threaded Actor state owning all `DirNode`s, `Subscription` edges,
/// `SymlinkScope`s, `WatchEventSource`, and `ScanScheduler`.
pub(crate) struct WatcherEngine {
  pub(crate) dirs: SlotMap<DirId, DirNode>,
  pub(crate) dir_by_path: InternedPathMap<DirId>,
  pub(crate) subs: SlotMap<SubId, Subscription>,

  pub(crate) logical_files: LogicalPathMap<LogicalSub>,
  pub(crate) logical_dirs: LogicalPathMap<LogicalSub>,
  pub(crate) logical_missing: LogicalPathMap<LogicalSub>,

  pub(crate) scopes: SlotMap<ScopeId, super::symlink_scope::SymlinkScope>,
  pub(crate) dir_symlink_edge_count: usize,

  pub(crate) event_source: Box<dyn WatchEventSource>,
  pub(crate) scan_scheduler: ScanScheduler,
  pub(crate) dispatch_queue: VecDeque<DirEvent>,
  pub(crate) attach_notices: Vec<AttachNotice>,

  pub(crate) ignored: Arc<IgnoredMatcher>,
  pub(crate) follow_symlinks: bool,
  pub(crate) poll_interval: Option<u32>,
  pub(crate) closed: bool,

  pub(crate) engine_tx: mpsc::UnboundedSender<EngineMsg>,
  pub(crate) resolved_tx: mpsc::UnboundedSender<ResolvedEvents>,
  pub(crate) next_batch_id: u64,
  pub(crate) active_watch_batch: Option<ActiveWatchBatch>,
  pub(crate) pending_control_ops: VecDeque<EngineMsg>,
}

impl WatcherEngine {
  pub(crate) fn new(
    ignored: Arc<IgnoredMatcher>,
    follow_symlinks: bool,
    poll_interval: Option<u32>,
    event_source: Box<dyn WatchEventSource>,
    engine_tx: mpsc::UnboundedSender<EngineMsg>,
    resolved_tx: mpsc::UnboundedSender<ResolvedEvents>,
  ) -> Self {
    let scan_tx = engine_tx.clone();
    let scan_scheduler = ScanScheduler::new(
      Arc::clone(&ignored),
      follow_symlinks,
      Arc::new(move |completed| {
        let _ = scan_tx.send(EngineMsg::ScanCompleted(completed));
      }),
    );
    Self {
      dirs: SlotMap::with_key(),
      dir_by_path: InternedPathMap::default(),
      subs: SlotMap::with_key(),
      logical_files: LogicalPathMap::default(),
      logical_dirs: LogicalPathMap::default(),
      logical_missing: LogicalPathMap::default(),
      scopes: SlotMap::with_key(),
      dir_symlink_edge_count: 0,
      event_source,
      scan_scheduler,
      dispatch_queue: VecDeque::new(),
      attach_notices: Vec::new(),
      ignored,
      follow_symlinks,
      poll_interval,
      closed: false,
      engine_tx,
      resolved_tx,
      next_batch_id: 1,
      active_watch_batch: None,
      pending_control_ops: VecDeque::new(),
    }
  }

  pub(crate) fn logical_map(&self, kind: LogicalKind) -> &LogicalPathMap<LogicalSub> {
    match kind {
      LogicalKind::File => &self.logical_files,
      LogicalKind::Directory => &self.logical_dirs,
      LogicalKind::Missing => &self.logical_missing,
    }
  }

  pub(crate) fn logical_map_mut(&mut self, kind: LogicalKind) -> &mut LogicalPathMap<LogicalSub> {
    match kind {
      LogicalKind::File => &mut self.logical_files,
      LogicalKind::Directory => &mut self.logical_dirs,
      LogicalKind::Missing => &mut self.logical_missing,
    }
  }

  pub(crate) fn get_or_create_dir(
    &mut self,
    path: &InternedPath,
    hint: Option<(bool, bool)>,
  ) -> DirId {
    let norm = normalize_dir_path(path);
    if let Some(&id) = self.dir_by_path.get(&norm) {
      return id;
    }

    let (exists, is_symlink_dir) = hint.unwrap_or_else(|| {
      let (is_dir, is_sym, _) = probe_directory(os_dir_path(&norm).as_ref());
      (is_dir, is_sym)
    });

    let id = self
      .dirs
      .insert_with_key(|id| DirNode::new(id, norm.clone(), exists, is_symlink_dir));
    self.dir_by_path.insert(norm.clone(), id);

    if exists {
      let os_id = self.event_source.acquire(id, norm);
      self.dirs[id].os_watch = Some(os_id);
      if is_symlink_dir && !self.follow_symlinks {
        self.attach_parent_guard(id, false);
      }
    } else {
      self.attach_parent_guard(id, true);
    }

    self.schedule_scan(id, ScanMode::Initial);
    id
  }

  pub(crate) fn watch_entry(
    &mut self,
    dir_path: &InternedPath,
    entry_path: InternedPath,
    start_time: u64,
    consumer: SubConsumer,
  ) -> SubId {
    let dir_id = self.get_or_create_dir(dir_path, None);
    let suppress_initial_missing = matches!(
      consumer,
      SubConsumer::ExternalEntry {
        suppress_initial_missing: true,
        ..
      }
    );
    let is_missing_sub = matches!(
      consumer,
      SubConsumer::ExternalEntry {
        kind: ExternalEntryKind::Missing,
        ..
      }
    );
    let sub_id = self.subs.insert(Subscription {
      dir: dir_id,
      target: SubTarget::Entry(entry_path.clone()),
      start_time,
      consumer,
      closed: false,
    });

    let dw = &mut self.dirs[dir_id];
    dw.refs += 1;
    dw.entry_subs
      .entry(entry_path.clone())
      .or_default()
      .push(sub_id);

    if dw.scan.is_scanning() {
      let mode = ScanMode::from_initial(dw.scan.is_initial());
      dw.scan.request_again(mode);
    } else if let Some((kind, safe_time)) =
      dw.check_entry_on_attach(&entry_path, start_time, is_missing_sub, suppress_initial_missing)
    {
      self.attach_notices.push(AttachNotice {
        sub_id,
        item: entry_path,
        kind,
        is_dir: false,
        safe_time,
      });
    }

    sub_id
  }

  pub(crate) fn watch_dir(
    &mut self,
    dir_path: &InternedPath,
    start_time: u64,
    depth: u32,
    consumer: SubConsumer,
    parent_has_missing_for_self: bool,
  ) -> SubId {
    let norm = normalize_dir_path(dir_path);
    let dir_id = self.get_or_create_dir(&norm, None);
    let is_nested_child = matches!(consumer, SubConsumer::NestedChild { .. });

    let sub_id = self.subs.insert(Subscription {
      dir: dir_id,
      target: SubTarget::SelfDir { depth },
      start_time,
      consumer,
      closed: false,
    });

    let (is_symlink_dir, exists, has_guard, os_watch) = {
      let dw = &mut self.dirs[dir_id];
      dw.refs += 1;
      dw.self_subs.push(sub_id);
      (
        dw.is_symlink_dir,
        dw.exists,
        dw.parent_guard.is_some(),
        dw.os_watch,
      )
    };

    if is_symlink_dir && !self.follow_symlinks && !has_guard {
      self.attach_parent_guard(dir_id, !exists);
    } else if cfg!(target_os = "macos")
      && self.poll_interval.is_none()
      && exists
      && !has_guard
      && !os_watch.is_some_and(|os_id| self.event_source.is_covered_by_recursive(os_id))
      && (!is_nested_child || self.dirs[dir_id].has_external_sub(&self.subs))
    {
      self.attach_parent_guard(dir_id, false);
    }

    let dw = &mut self.dirs[dir_id];
    let effects = dw.recompute_nesting(&self.subs, self.follow_symlinks);
    if dw.scan.is_scanning() {
      let mode = ScanMode::from_initial(dw.scan.is_initial());
      dw.scan.request_again(mode);
    } else if !dw.scan.is_initial() {
      let dir_mtime = (start_time > 1 && dw.exists)
        .then(|| crate::time::disk_mtime(&norm))
        .flatten();
      let notices =
        dw.collect_dir_attach_events(start_time, parent_has_missing_for_self, dir_mtime);
      for (item, kind, safe_time) in notices {
        self.attach_notices.push(AttachNotice {
          sub_id,
          item,
          kind,
          is_dir: kind == ChangeKind::UnlinkDir,
          safe_time,
        });
      }
    }

    self.apply_effects(effects);
    sub_id
  }

  pub(crate) fn close_sub(&mut self, sub_id: SubId) {
    let mut stack = vec![sub_id];
    while let Some(id) = stack.pop() {
      let Some(sub) = self.subs.get_mut(id) else {
        continue;
      };
      if sub.closed {
        continue;
      }
      sub.closed = true;
      let dir_id = sub.dir;
      let target = sub.target.clone();
      let is_dir_symlink = matches!(
        sub.consumer,
        SubConsumer::NestedChild {
          entry_path: ref ep,
          ..
        } if self.dirs.get(dir_id).is_some_and(|d| &d.path != ep)
      );
      if is_dir_symlink {
        self.dir_symlink_edge_count = self.dir_symlink_edge_count.saturating_sub(1);
      }
      self.subs.remove(id);

      let Some(dw) = self.dirs.get_mut(dir_id) else {
        continue;
      };
      dw.refs = dw.refs.saturating_sub(1);
      match target {
        SubTarget::SelfDir { .. } => {
          dw.self_subs.retain(|s| *s != id);
        }
        SubTarget::Entry(entry) => {
          if let Some(list) = dw.entry_subs.get_mut(&entry) {
            list.retain(|s| *s != id);
            if list.is_empty() {
              dw.entry_subs.remove(&entry);
            }
          }
        }
      }

      if dw.refs == 0 {
        self.teardown_dir(dir_id, &mut stack);
      } else {
        let effects = dw.recompute_nesting(&self.subs, self.follow_symlinks);
        self.collect_effects_into_stack(effects, &mut stack);
      }
    }
  }

  pub(crate) fn run_cycle_gc_if_needed(&mut self) {
    if self.dir_symlink_edge_count == 0 {
      return;
    }
    let unreachable = collect_unreachable_dirs(&self.dirs, &self.subs);
    if unreachable.is_empty() {
      return;
    }
    let mut stack = Vec::new();
    for dir_id in unreachable {
      if self.dirs.contains_key(dir_id) {
        self.teardown_dir(dir_id, &mut stack);
      }
    }
    while let Some(sub_id) = stack.pop() {
      self.close_sub(sub_id);
    }
  }

  fn teardown_dir(&mut self, dir_id: DirId, close_stack: &mut Vec<SubId>) {
    let Some(mut dw) = self.dirs.remove(dir_id) else {
      return;
    };
    self.dir_by_path.remove(&dw.path);
    dw.scan.cancel();
    if let Some(os_id) = dw.os_watch.take() {
      self.event_source.release(os_id);
    }
    if let Some(guard) = dw.parent_guard.take() {
      close_stack.push(guard);
    }
    for (entry_path, state) in dw.directories.drain() {
      if let ChildDirState::Nested {
        sub,
        followed_real_path,
      } = state
      {
        close_stack.push(sub);
        if let (Some(scope_id), Some(real_path)) = (dw.scope, followed_real_path) {
          self.release_scope_target(scope_id, &real_path, dir_id, &entry_path);
        }
      }
    }
    for (_, binding) in dw.symlink_file_targets.drain() {
      if let FileLinkTarget::Watched { sub, .. } = binding.target {
        close_stack.push(sub);
      }
    }
    if let Some(scope_id) = dw.scope
      && let Some(scope) = self.scopes.get_mut(scope_id)
    {
      scope.forget_waiting_for_dir(dir_id);
    }
    for sub_id in dw.self_subs.into_iter().chain(dw.entry_subs.into_values().flatten()) {
      if let Some(sub) = self.subs.get_mut(sub_id) {
        sub.closed = true;
      }
      self.subs.remove(sub_id);
    }
  }

  pub(crate) fn schedule_scan(&mut self, dir_id: DirId, mode: ScanMode) {
    if self.closed {
      return;
    }
    let Some(dw) = self.dirs.get_mut(dir_id) else {
      return;
    };
    if dw.scan.is_scanning() {
      dw.scan.request_again(mode);
      return;
    }
    let scan_id = dw.scan.begin();
    let req = ScanRequest {
      dir_id,
      dir_path: dw.path.clone(),
      scan_id,
      mode,
      nested_watching: dw.nested_watching,
      watched_entries: dw.watched_entry_paths(),
      real_chain: dw.real_chain.clone(),
    };
    self.scan_scheduler.enqueue(req);
  }

  pub(crate) fn request_live_entry_stat(
    &mut self,
    dir_id: DirId,
    entry_path: InternedPath,
    appeared: bool,
  ) {
    let Some(dw) = self.dirs.get_mut(dir_id) else {
      return;
    };
    if let Some(pending_again) = dw.active_stats.get_mut(&entry_path) {
      *pending_again = true;
      return;
    }
    dw.active_stats.insert(entry_path.clone(), false);
    let dir_path = dw.path.clone();
    let is_watched = dw.has_entry_sub(&entry_path);
    let nested_watching = dw.nested_watching;
    let follow_symlinks = self.follow_symlinks;
    let ignored = Arc::clone(&self.ignored);
    let tx = self.engine_tx.clone();
    spawn_entry_stat_job(
      dir_id,
      dir_path,
      entry_path,
      appeared,
      is_watched,
      follow_symlinks,
      nested_watching,
      ignored,
      move |completed| {
        let _ = tx.send(EngineMsg::EntryStatCompleted(completed));
      },
    );
  }

  pub(crate) fn emit_resolved_if_any(&self, events: Option<ResolvedEvents>) {
    if let Some(batch) = events {
      let _ = self.resolved_tx.send(batch);
    }
  }

  pub(crate) fn wrap_single_event(
    dep: InternedPath,
    raw: InternedPath,
    kind: FsEventKind,
  ) -> ResolvedEvents {
    ResolvedEvents {
      dependencies: vec![FsEvent { path: dep, kind }],
      raw: vec![FsEvent { path: raw, kind }],
      recovered: Vec::new(),
      context_removal: None,
    }
  }

  pub(crate) fn empty_batch() -> EventBatch {
    Vec::new()
  }
}
