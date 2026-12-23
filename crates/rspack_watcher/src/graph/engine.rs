use std::{collections::VecDeque, sync::Arc};

use rspack_paths::{InternedPath, InternedPathMap};
use rspack_util::fx_hash::{FxHashMap, FxHashSet};
use slotmap::SlotMap;
use tokio::sync::mpsc;

use super::{
  dir_attach::{AttachEntryCheck, DirAttachScope},
  dir_node::{ChildDirState, DirNode, FileLinkTarget},
  injected::InjectedQueue,
  messages::{EngineMsg, WeakEngineTx},
  types::{
    ChangeKind, DirEvent, DirId, ExternalEntryKind, LiveStatFlags, LogicalKind, LogicalSub,
    RealChain, SubConsumer, SubId, SubTarget, Subscription,
  },
};
use crate::{
  ResolvedEvents,
  event_source::WatchEventSource,
  ignored::IgnoredMatcher,
  paths::{LogicalPath, LogicalPathMap, normalize_dir_path, os_dir_path},
  scan::{
    ScanMode,
    pipeline::{ScanRequest, spawn_entry_stat_job},
    scheduler::ScanScheduler,
  },
  time::probe_directory,
};

pub(crate) struct AttachNotice {
  pub(crate) sub_id: SubId,
  pub(crate) item: InternedPath,
  pub(crate) kind: ChangeKind,
  pub(crate) safe_time: u64,
}

pub(crate) struct ActiveWatchBatch {
  pub(crate) batch_id: u64,
  pub(crate) start_ms: u64,
  pub(crate) deferred_close: Vec<LogicalSub>,
  pub(crate) deferred_initial_missing: Vec<DirEvent>,
}

#[derive(Default)]
pub(crate) struct DeferredBatchScans {
  order: Vec<(DirId, ScanMode)>,
  index: FxHashMap<DirId, usize>,
}

impl DeferredBatchScans {
  fn push(&mut self, dir_id: DirId, mode: ScanMode) {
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

/// Single-threaded Actor state owning all `DirNode`s, `Subscription` edges,
/// `WatchEventSource`, and `ScanScheduler`.
pub(crate) struct WatcherEngine {
  pub(crate) dirs: SlotMap<DirId, DirNode>,
  pub(crate) dir_by_path: InternedPathMap<DirId>,
  pub(crate) unreadable_dirs: FxHashSet<DirId>,
  pub(crate) unreadable_recovery_index: InternedPathMap<FxHashSet<DirId>>,
  pub(crate) subs: SlotMap<SubId, Subscription>,

  pub(crate) logical_files: LogicalPathMap<LogicalSub>,
  pub(crate) logical_dirs: LogicalPathMap<LogicalSub>,
  pub(crate) logical_missing: LogicalPathMap<LogicalSub>,
  pub(crate) logical_missing_by_norm: InternedPathMap<Vec<LogicalPath>>,

  pub(crate) event_source: Box<dyn WatchEventSource>,
  pub(crate) scan_scheduler: ScanScheduler,
  pub(crate) dispatch_queue: VecDeque<DirEvent>,
  pub(crate) attach_notices: Vec<AttachNotice>,

  pub(crate) ignored: Arc<IgnoredMatcher>,
  pub(crate) follow_symlinks: bool,
  pub(crate) closed: bool,

  pub(crate) engine_tx: WeakEngineTx,
  pub(crate) resolved_tx: mpsc::UnboundedSender<ResolvedEvents>,
  pub(crate) next_batch_id: u64,
  pub(crate) active_watch_batch: Option<ActiveWatchBatch>,
  pub(crate) pending_control_ops: VecDeque<EngineMsg>,
  pub(crate) waiting_watch_dones: Vec<tokio::sync::oneshot::Sender<()>>,
  pub(crate) deferred_batch_scans: Option<DeferredBatchScans>,
  pub(crate) injected: InjectedQueue,
}

impl WatcherEngine {
  pub(crate) fn new(
    ignored: Arc<IgnoredMatcher>,
    follow_symlinks: bool,
    event_source: Box<dyn WatchEventSource>,
    engine_tx: WeakEngineTx,
    resolved_tx: mpsc::UnboundedSender<ResolvedEvents>,
  ) -> Self {
    let scan_tx = engine_tx.clone();
    let is_polling = event_source.is_polling();
    let scan_scheduler = ScanScheduler::new(
      Arc::clone(&ignored),
      follow_symlinks,
      is_polling,
      Arc::new(move |completed| {
        scan_tx.send(EngineMsg::ScanCompleted(completed));
      }),
    );
    Self {
      dirs: SlotMap::with_key(),
      dir_by_path: InternedPathMap::default(),
      unreadable_dirs: FxHashSet::default(),
      unreadable_recovery_index: InternedPathMap::default(),
      subs: SlotMap::with_key(),
      logical_files: LogicalPathMap::default(),
      logical_dirs: LogicalPathMap::default(),
      logical_missing: LogicalPathMap::default(),
      logical_missing_by_norm: InternedPathMap::default(),
      event_source,
      scan_scheduler,
      dispatch_queue: VecDeque::new(),
      attach_notices: Vec::new(),
      ignored,
      follow_symlinks,
      closed: false,
      engine_tx,
      resolved_tx,
      next_batch_id: 1,
      active_watch_batch: None,
      pending_control_ops: VecDeque::new(),
      waiting_watch_dones: Vec::new(),
      deferred_batch_scans: None,
      injected: InjectedQueue::default(),
    }
  }

  pub(crate) fn flush_waiting_watch_dones(&mut self) {
    if self.waiting_watch_dones.is_empty() || self.active_watch_batch.is_some() {
      return;
    }
    #[cfg(feature = "testing")]
    let wait_for_initial_scans = self.scan_scheduler.is_auto_pump();
    #[cfg(not(feature = "testing"))]
    let wait_for_initial_scans = true;
    if wait_for_initial_scans
      && self
        .dirs
        .values()
        .any(|dw| dw.scan.is_initial() && dw.scan.is_scanning())
    {
      return;
    }
    for done in self.waiting_watch_dones.drain(..) {
      let _ = done.send(());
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

  pub(crate) fn has_exact_logical_missing(&self, logical: &LogicalPath) -> bool {
    self.logical_missing.contains_key(logical)
  }

  pub(crate) fn has_normalized_logical_missing(&self, logical: &LogicalPath) -> bool {
    self
      .logical_missing_by_norm
      .contains_key(&logical.normalized_dir())
  }

  pub(crate) fn get_or_create_dir(
    &mut self,
    path: &InternedPath,
    hint: Option<(bool, bool)>,
  ) -> (DirId, bool) {
    let norm = normalize_dir_path(path);
    if let Some(&id) = self.dir_by_path.get(&norm) {
      return (id, false);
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
      if matches!(
        std::fs::metadata(os_dir_path(&norm).as_ref()),
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied
      ) {
        self.set_dir_unreadable(id, true);
      }
      self.attach_parent_guard(id, true);
    }

    (id, true)
  }

  pub(crate) fn watch_entry(
    &mut self,
    dir_path: &InternedPath,
    entry_path: InternedPath,
    start_time: u64,
    consumer: SubConsumer,
  ) -> SubId {
    let (dir_id, created) = self.get_or_create_dir(dir_path, None);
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
    let is_external = matches!(consumer, SubConsumer::ExternalEntry { .. });
    let sub_id = self.subs.insert(Subscription {
      dir: dir_id,
      target: SubTarget::Entry(entry_path.clone()),
      start_time,
      consumer,
      closed: false,
      detached: false,
    });

    let (rescan_mode, schedule_incremental, attach_notice) = {
      let dw = &mut self.dirs[dir_id];
      dw.refs += 1;
      dw.entry_subs
        .entry(entry_path.clone())
        .or_default()
        .push(sub_id);
      if !created
        && is_external
        && dw.os_watch.is_none()
        && !dw.exists
        && probe_directory(os_dir_path(&dw.path).as_ref()).0
      {
        let os_id = self.event_source.acquire(dir_id, dw.path.clone());
        dw.os_watch = Some(os_id);
      }
      let rescan_mode =
        (!created && dw.scan.is_scanning()).then(|| ScanMode::from_initial(dw.scan.is_initial()));
      let attach_check = if created {
        AttachEntryCheck::None
      } else {
        dw.check_entry_on_attach(
          &entry_path,
          start_time,
          is_missing_sub,
          suppress_initial_missing,
        )
      };
      let mut schedule_incremental = false;
      let attach_notice = match attach_check {
        AttachEntryCheck::Notice(kind, safe_time) => Some((kind, safe_time)),
        AttachEntryCheck::NeedsScan => {
          if is_external {
            dw.scan.record_pending_missing_check(entry_path.clone());
            schedule_incremental = !dw.scan.is_scanning();
          }
          None
        }
        AttachEntryCheck::None => {
          if !created
            && is_external
            && !is_missing_sub
            && !suppress_initial_missing
            && !dw.scan.is_initial()
            && dw.scan.is_scanning()
            && !dw
              .files
              .get(&entry_path)
              .is_some_and(|rec| rec.time.is_some())
            && !dw
              .directories
              .contains_key(&normalize_dir_path(&entry_path))
          {
            dw.scan.record_pending_missing_check(entry_path.clone());
          }
          None
        }
      };
      (rescan_mode, schedule_incremental, attach_notice)
    };

    if created {
      self.schedule_scan(dir_id, ScanMode::Initial);
    } else {
      if let Some(mode) = rescan_mode {
        self.dirs[dir_id].scan.request_again(mode);
      } else if schedule_incremental {
        self.schedule_scan(dir_id, ScanMode::Incremental);
      }
      if let Some((kind, safe_time)) = attach_notice {
        self.attach_notices.push(AttachNotice {
          sub_id,
          item: entry_path,
          kind,
          safe_time,
        });
      }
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
    self.watch_dir_with_chain(
      dir_path,
      start_time,
      depth,
      consumer,
      parent_has_missing_for_self,
      None,
    )
  }

  pub(crate) fn watch_dir_with_chain(
    &mut self,
    dir_path: &InternedPath,
    start_time: u64,
    depth: u32,
    consumer: SubConsumer,
    parent_has_missing_for_self: bool,
    initial_chain: Option<RealChain>,
  ) -> SubId {
    let norm = normalize_dir_path(dir_path);
    let (dir_id, created) = self.get_or_create_dir(&norm, None);

    let is_external = matches!(consumer, SubConsumer::ExternalDir { .. });
    let sub_id = self.subs.insert(Subscription {
      dir: dir_id,
      target: SubTarget::SelfDir { depth },
      start_time,
      consumer,
      closed: false,
      detached: false,
    });

    let (is_symlink_dir, exists, has_guard) = {
      let dw = &mut self.dirs[dir_id];
      if created && dw.real_chain.is_none() {
        dw.real_chain = initial_chain;
      }
      dw.refs += 1;
      dw.self_subs.push(sub_id);
      if !created
        && is_external
        && dw.os_watch.is_none()
        && !dw.exists
        && probe_directory(os_dir_path(&norm).as_ref()).0
      {
        let os_id = self.event_source.acquire(dir_id, norm.clone());
        dw.os_watch = Some(os_id);
      }
      (dw.is_symlink_dir, dw.exists, dw.parent_guard.is_some())
    };

    if is_symlink_dir && !self.follow_symlinks && !has_guard {
      self.attach_parent_guard(dir_id, !exists);
    }

    let (effects, scan_action) = {
      let dw = &mut self.dirs[dir_id];
      let was_nested_watching = dw.nested_watching;
      let effects = dw.recompute_nesting(&self.subs, self.follow_symlinks);
      let scan_action = (!created
        && dw.scan.is_scanning()
        && (is_external || (!was_nested_watching && dw.nested_watching)))
        .then(|| ScanMode::from_initial(dw.scan.is_initial()));
      if !created && !dw.scan.is_initial() {
        let dir_mtime = (start_time > 1 && dw.exists)
          .then(|| crate::time::disk_mtime(&norm))
          .flatten();
        let attach_scope = if is_external || !was_nested_watching {
          DirAttachScope::EntriesAndDir
        } else {
          DirAttachScope::DirOnly
        };
        let notices = dw.collect_dir_attach_events(
          start_time,
          parent_has_missing_for_self,
          dir_mtime,
          attach_scope,
        );
        for (item, kind, safe_time) in notices {
          if !is_external && kind == ChangeKind::UnlinkDir {
            continue;
          }
          self.attach_notices.push(AttachNotice {
            sub_id,
            item,
            kind,
            safe_time,
          });
        }
      }
      (effects, scan_action)
    };

    if created {
      self.schedule_scan(dir_id, ScanMode::Initial);
    } else if let Some(mode) = scan_action {
      self.dirs[dir_id].scan.request_again(mode);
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
          let emptied = if let Some(list) = dw.entry_subs.get_mut(&entry) {
            list.retain(|s| *s != id);
            list.is_empty()
          } else {
            false
          };
          if emptied {
            dw.entry_subs.remove(&entry);
            dw.clear_file(&entry, crate::time::FileRecord::clear_absent);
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

  fn unreadable_index_keys(path: &InternedPath) -> [Option<InternedPath>; 2] {
    let norm = normalize_dir_path(path);
    let parent = DirNode::owner_path(&norm).filter(|p| p != &norm);
    [Some(norm), parent]
  }

  pub(crate) fn set_dir_unreadable(&mut self, dir_id: DirId, unreadable: bool) -> bool {
    if unreadable {
      if !self.unreadable_dirs.insert(dir_id) {
        return false;
      }
      if let Some(path) = self.dirs.get(dir_id).map(|dw| dw.path.clone()) {
        for key in Self::unreadable_index_keys(&path).into_iter().flatten() {
          self
            .unreadable_recovery_index
            .entry(key)
            .or_default()
            .insert(dir_id);
        }
      }
      true
    } else {
      if !self.unreadable_dirs.remove(&dir_id) {
        return false;
      }
      if let Some(path) = self.dirs.get(dir_id).map(|dw| dw.path.clone()) {
        self.remove_unreadable_index(dir_id, &path);
      }
      true
    }
  }

  fn remove_unreadable_index(&mut self, dir_id: DirId, path: &InternedPath) {
    for key in Self::unreadable_index_keys(path).into_iter().flatten() {
      if let Some(ids) = self.unreadable_recovery_index.get_mut(&key) {
        ids.remove(&dir_id);
        if ids.is_empty() {
          self.unreadable_recovery_index.remove(&key);
        }
      }
    }
  }

  fn teardown_dir(&mut self, dir_id: DirId, close_stack: &mut Vec<SubId>) {
    let Some(mut dw) = self.dirs.remove(dir_id) else {
      return;
    };
    self.dir_by_path.remove(&dw.path);
    if self.unreadable_dirs.remove(&dir_id) {
      self.remove_unreadable_index(dir_id, &dw.path);
    }
    dw.scan.cancel();
    if let Some(os_id) = dw.os_watch.take() {
      self.event_source.release(os_id);
    }
    if let Some(guard) = dw.parent_guard.take() {
      close_stack.push(guard);
    }
    for (_, state) in dw.directories.drain() {
      if let ChildDirState::Nested { sub, .. } = state {
        close_stack.push(sub);
      }
    }
    for (_, binding) in dw.symlink_file_targets.drain() {
      if let FileLinkTarget::Watched { sub, .. } = binding.target {
        close_stack.push(sub);
      }
    }
    for sub_id in dw
      .self_subs
      .into_iter()
      .chain(dw.entry_subs.into_values().flatten())
    {
      if let Some(sub) = self.subs.get_mut(sub_id) {
        sub.closed = true;
      }
      self.subs.remove(sub_id);
    }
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

  pub(crate) fn schedule_scan(&mut self, dir_id: DirId, mode: ScanMode) {
    if self.closed {
      return;
    }
    if let Some(batch) = &mut self.deferred_batch_scans {
      batch.push(dir_id, mode);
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
    self.request_live_entry_stat_with_flags(
      dir_id,
      entry_path,
      LiveStatFlags {
        appeared,
        ..LiveStatFlags::default()
      },
    );
  }

  pub(crate) fn request_live_entry_stat_with_flags(
    &mut self,
    dir_id: DirId,
    entry_path: InternedPath,
    flags: LiveStatFlags,
  ) {
    let Some(dw) = self.dirs.get_mut(dir_id) else {
      return;
    };
    if let Some((pending_again, pending_flags)) = dw.active_stats.get_mut(&entry_path) {
      *pending_again = true;
      pending_flags.appeared |= flags.appeared;
      pending_flags.explicit_remove |= flags.explicit_remove;
      pending_flags.injected |= flags.injected;
      pending_flags.suppress_dir_events &= flags.suppress_dir_events;
      return;
    }
    dw.active_stats
      .insert(entry_path.clone(), (false, LiveStatFlags::default()));
    let dir_path = dw.path.clone();
    let follow_target_mtime =
      !self.follow_symlinks && !self.event_source.is_polling() && dw.has_entry_sub(&entry_path);
    let nested_watching = dw.nested_watching;
    if flags.injected {
      self.injected.on_stat_started();
    }
    let follow_symlinks = self.follow_symlinks;
    let ignored = Arc::clone(&self.ignored);
    let tx = self.engine_tx.clone();
    spawn_entry_stat_job(
      dir_id,
      dir_path,
      entry_path,
      flags,
      follow_target_mtime,
      follow_symlinks,
      nested_watching,
      ignored,
      move |completed| {
        tx.send(EngineMsg::EntryStatCompleted(completed));
      },
    );
  }

  pub(crate) fn emit_resolved_if_any(&self, events: Option<ResolvedEvents>) {
    if let Some(batch) = events {
      let _ = self.resolved_tx.send(batch);
    }
  }
}
