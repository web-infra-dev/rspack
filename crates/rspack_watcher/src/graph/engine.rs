use std::{collections::VecDeque, sync::Arc};

use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
use rspack_util::fx_hash::{FxHashMap, FxHashSet};
use slotmap::SlotMap;
use tokio::sync::mpsc;

use super::{
  dir_attach::{AttachEntryCheck, DirAttachScope},
  dir_node::{ActiveStat, ChildDirState, DirNode, FileLinkTarget},
  injected::InjectedQueue,
  messages::{EngineMsg, WeakEngineTx},
  rebind::CachedHopState,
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
  pub(crate) has_pending_rebinds: bool,
  pub(crate) deferred_close: Vec<LogicalSub>,
  pub(crate) deferred_initial_missing: Vec<DirEvent>,
  pub(crate) preexisting_external_entries: InternedPathSet,
  pub(crate) preexisting_external_dirs: InternedPathSet,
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
  pub(crate) unreadable_by_parent: InternedPathMap<FxHashSet<DirId>>,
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
  pub(crate) dirty_rebinds: FxHashSet<(LogicalKind, LogicalPath)>,
  pub(crate) dirty_rebind_roots: InternedPathSet,
  pub(crate) hop_resolved: InternedPathMap<CachedHopState>,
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
      unreadable_by_parent: InternedPathMap::default(),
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
      dirty_rebinds: FxHashSet::default(),
      dirty_rebind_roots: InternedPathSet::default(),
      hop_resolved: InternedPathMap::default(),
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
      self.sync_parent_guard(id);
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

  pub(crate) fn watch_entry(
    &mut self,
    dir_path: &InternedPath,
    entry_path: InternedPath,
    start_time: u64,
    consumer: SubConsumer,
  ) -> SubId {
    self.watch_entry_inner(dir_path, entry_path, start_time, consumer, false)
  }

  pub(crate) fn watch_entry_inner(
    &mut self,
    dir_path: &InternedPath,
    entry_path: InternedPath,
    start_time: u64,
    consumer: SubConsumer,
    suppress_attach_notice: bool,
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
      let list = dw.entry_subs.entry(entry_path.clone()).or_default();
      if is_external
        && let Some(pos) = list.iter().rposition(|&id| {
          self
            .subs
            .get(id)
            .is_some_and(|s| !s.closed && matches!(s.consumer, SubConsumer::ExternalEntry { .. }))
        })
      {
        list.insert(pos + 1, sub_id);
      } else {
        list.push(sub_id);
      }
      if !created && is_external && dw.os_watch.is_none() && !dw.exists {
        let (is_dir, is_symlink_dir, _) = probe_directory(os_dir_path(&dw.path).as_ref());
        if is_dir {
          dw.is_symlink_dir = is_symlink_dir;
          let os_id = self.event_source.acquire(dir_id, dw.path.clone());
          dw.os_watch = Some(os_id);
        }
      }
      let rescan_mode =
        (!created && dw.scan.is_scanning()).then(|| ScanMode::from_initial(dw.scan.is_initial()));
      let attach_check = if created || suppress_attach_notice {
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
    self.watch_dir_inner(
      dir_path,
      start_time,
      depth,
      consumer,
      parent_has_missing_for_self,
      None,
      false,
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
    self.watch_dir_inner(
      dir_path,
      start_time,
      depth,
      consumer,
      parent_has_missing_for_self,
      initial_chain,
      false,
    )
  }

  #[allow(clippy::too_many_arguments)]
  pub(crate) fn watch_dir_inner(
    &mut self,
    dir_path: &InternedPath,
    start_time: u64,
    depth: u32,
    consumer: SubConsumer,
    parent_has_missing_for_self: bool,
    initial_chain: Option<RealChain>,
    suppress_attach_notice: bool,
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

    {
      let dw = &mut self.dirs[dir_id];
      if created && dw.real_chain.is_none() {
        dw.real_chain = initial_chain;
      }
      dw.refs += 1;
      dw.self_subs.push(sub_id);
      if !created && is_external && dw.os_watch.is_none() && !dw.exists {
        let (is_dir, is_symlink_dir, _) = probe_directory(os_dir_path(&norm).as_ref());
        if is_dir {
          dw.is_symlink_dir = is_symlink_dir;
          let os_id = self.event_source.acquire(dir_id, norm.clone());
          dw.os_watch = Some(os_id);
        }
      }
    }

    self.sync_parent_guard(dir_id);

    let (effects, scan_action) = {
      let dw = &mut self.dirs[dir_id];
      let was_nested_watching = dw.nested_watching;
      let effects = dw.recompute_nesting(&self.subs, self.follow_symlinks);
      let scan_action = (!created
        && dw.scan.is_scanning()
        && (is_external || (!was_nested_watching && dw.nested_watching)))
        .then(|| ScanMode::from_initial(dw.scan.is_initial()));
      if !created && !suppress_attach_notice && !dw.scan.is_initial() {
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
    self.close_subs(vec![sub_id]);
  }

  #[inline(never)]
  pub(crate) fn close_subs(&mut self, mut stack: Vec<SubId>) {
    if stack.is_empty() {
      return;
    }
    let mut touched_dirs = Vec::new();
    let mut touched_dirs_seen: FxHashSet<DirId> = FxHashSet::default();
    let mut touched_self_dirs = Vec::new();
    let mut touched_self_seen: FxHashSet<DirId> = FxHashSet::default();
    let mut touched_entries = Vec::new();
    let mut touched_entries_seen = InternedPathSet::default();
    let mut orphaned_explicit_removes = InternedPathSet::default();

    while !stack.is_empty() {
      let batch = std::mem::take(&mut stack);
      for id in batch {
        let Some(sub) = self.subs.remove(id) else {
          continue;
        };
        if sub.closed {
          continue;
        }
        let dir_id = sub.dir;
        let Some(dw) = self.dirs.get_mut(dir_id) else {
          continue;
        };
        dw.refs = dw.refs.saturating_sub(1);
        if touched_dirs_seen.insert(dir_id) {
          touched_dirs.push(dir_id);
        }
        match sub.target {
          SubTarget::SelfDir { .. } => {
            if touched_self_seen.insert(dir_id) {
              touched_self_dirs.push(dir_id);
            }
          }
          SubTarget::Entry(entry) => {
            if touched_entries_seen.insert(entry.clone()) {
              touched_entries.push((dir_id, entry));
            }
          }
        }
      }

      for &dir_id in &touched_self_dirs {
        if let Some(dw) = self.dirs.get_mut(dir_id)
          && dw.refs > 0
        {
          dw.self_subs.retain(|s| self.subs.contains_key(*s));
        }
      }
      touched_self_dirs.clear();
      touched_self_seen.clear();

      for (dir_id, entry) in &touched_entries {
        if let Some(dw) = self.dirs.get_mut(*dir_id)
          && dw.refs > 0
        {
          let emptied = if let Some(list) = dw.entry_subs.get_mut(entry) {
            list.retain(|s| self.subs.contains_key(*s));
            list.is_empty()
          } else {
            false
          };
          if emptied {
            dw.entry_subs.remove(entry);
            dw.clear_file(entry, crate::time::FileRecord::clear_absent);
          }
        }
      }
      touched_entries.clear();
      touched_entries_seen.clear();

      for &dir_id in &touched_dirs {
        let Some(dw) = self.dirs.get_mut(dir_id) else {
          continue;
        };
        if dw.refs == 0 {
          self.teardown_dir(dir_id, &mut stack, &mut orphaned_explicit_removes);
        } else {
          let effects = dw.recompute_nesting(&self.subs, self.follow_symlinks);
          self.collect_effects_into_stack(effects, &mut stack);
        }
      }
      touched_dirs.clear();
      touched_dirs_seen.clear();
    }
    if !self.closed && !orphaned_explicit_removes.is_empty() {
      self.handoff_orphaned_explicit_removes(orphaned_explicit_removes);
    }
  }

  fn unreadable_parent_key(path: &InternedPath) -> Option<InternedPath> {
    let norm = normalize_dir_path(path);
    DirNode::owner_path(&norm).filter(|p| p != &norm)
  }

  pub(crate) fn set_dir_unreadable(&mut self, dir_id: DirId, unreadable: bool) -> bool {
    if unreadable {
      if !self.unreadable_dirs.insert(dir_id) {
        return false;
      }
      if let Some(key) = self
        .dirs
        .get(dir_id)
        .and_then(|dw| Self::unreadable_parent_key(&dw.path))
      {
        self
          .unreadable_by_parent
          .entry(key)
          .or_default()
          .insert(dir_id);
      }
      true
    } else {
      if !self.unreadable_dirs.remove(&dir_id) {
        return false;
      }
      if let Some(path) = self.dirs.get(dir_id).map(|dw| dw.path.clone()) {
        self.remove_unreadable_parent(dir_id, &path);
      }
      true
    }
  }

  fn remove_unreadable_parent(&mut self, dir_id: DirId, path: &InternedPath) {
    if let Some(key) = Self::unreadable_parent_key(path)
      && let Some(ids) = self.unreadable_by_parent.get_mut(&key)
    {
      ids.remove(&dir_id);
      if ids.is_empty() {
        self.unreadable_by_parent.remove(&key);
      }
    }
  }

  fn teardown_dir(
    &mut self,
    dir_id: DirId,
    close_stack: &mut Vec<SubId>,
    orphaned_explicit_removes: &mut InternedPathSet,
  ) {
    let Some(mut dw) = self.dirs.remove(dir_id) else {
      return;
    };
    self.dir_by_path.remove(&dw.path);
    if self.unreadable_dirs.remove(&dir_id) {
      self.remove_unreadable_parent(dir_id, &dw.path);
    }
    for (entry_path, stat) in dw.active_stats.drain() {
      if stat.has_pending_explicit_remove() {
        orphaned_explicit_removes.insert(normalize_dir_path(&entry_path));
      }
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

  fn handoff_orphaned_explicit_removes(&self, norms: InternedPathSet) {
    let mut matches: Vec<(DirId, InternedPath)> = self
      .dirs
      .iter()
      .filter(|(_, dw)| {
        dw.exists
          && norms
            .iter()
            .any(|norm| dw.path == *norm || dw.path.as_path().starts_with(norm.as_path()))
      })
      .map(|(dir_id, dw)| (dir_id, dw.path.clone()))
      .collect();
    matches.sort_by_key(|(_, path)| path.as_str().len());

    let mut selected_roots: Vec<InternedPath> = Vec::new();
    for (dir_id, dir_path) in matches {
      if selected_roots
        .iter()
        .any(|root| dir_path.as_path().starts_with(root.as_path()))
      {
        continue;
      }
      selected_roots.push(dir_path.clone());
      let captured_watch = self.dirs[dir_id].os_watch;
      if self.ignored.is_async() {
        self.spawn_dir_self_removed(dir_id, dir_path, captured_watch);
      } else {
        self.engine_tx.send(EngineMsg::DirSelfRemoved {
          dir_id,
          captured_watch,
        });
      }
    }
  }

  pub(crate) fn spawn_dir_self_removed(
    &self,
    dir_id: DirId,
    dir_path: InternedPath,
    captured_watch: Option<super::OsWatchId>,
  ) {
    let ignored = Arc::clone(&self.ignored);
    let tx = self.engine_tx.clone();
    super::spawn_detached(async move {
      let _ = ignored.is_ignored(dir_path.as_str()).await;
      tx.send(EngineMsg::DirSelfRemoved {
        dir_id,
        captured_watch,
      });
    });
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
    if let Some(pending) = dw.active_stats.get_mut(&entry_path) {
      pending.recheck = true;
      pending.next_flags.appeared |= flags.appeared;
      pending.next_flags.explicit_remove |= flags.explicit_remove;
      pending.next_flags.injected |= flags.injected;
      pending.next_flags.suppress_dir_events &= flags.suppress_dir_events;
      return;
    }
    dw.active_stats.insert(
      entry_path.clone(),
      ActiveStat {
        in_flight_explicit_remove: flags.explicit_remove,
        recheck: false,
        next_flags: LiveStatFlags::default(),
      },
    );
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
