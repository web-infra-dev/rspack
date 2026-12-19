use rspack_paths::InternedPath;
use rspack_util::fx_hash::FxHashMap;
use tokio::sync::oneshot;

use crate::{
  EventBatch,
  paths::{LogicalPath, TargetPathMap},
  scan::{
    DirWatchHook, ScanAncestry, ScanMode, ScanScheduler, TreeScanner, apply_scan_completed,
    pipeline::ScanCompleted, try_begin_scan,
  },
  watcher_manager::WatcherManager,
};

#[derive(Clone, Copy)]
pub(crate) enum RecoveryScanStage {
  NewSubdir,
  UnreadableNested,
  UnreadableNonNested,
  AbsentScan,
  ReappearedNonNested,
  ReappearedNested,
  IgnoredParentNonNested,
  IgnoredParentNested,
}

pub(crate) enum ScanSessionPurpose {
  WatchInitial {
    done: oneshot::Sender<()>,
    deferred_prune: Vec<InternedPath>,
    dangling_links: TargetPathMap<Vec<LogicalPath>>,
  },
  RefreshFileLink {
    dangling_links: TargetPathMap<Vec<LogicalPath>>,
  },
  EventRecovery {
    event_id: u64,
    stage: RecoveryScanStage,
  },
  #[cfg(feature = "testing")]
  TestingContextScan {
    attach_paths: Vec<InternedPath>,
    done: oneshot::Sender<Vec<InternedPath>>,
  },
  #[cfg(feature = "testing")]
  TestingScan,
}

struct ScanSession {
  scanner: TreeScanner,
  pending_scans: usize,
  use_watch_hook: bool,
  purpose: ScanSessionPurpose,
}

pub(crate) enum SessionStartOutcome {
  Started,
  FinishedImmediately {
    events: EventBatch,
    purpose: ScanSessionPurpose,
  },
}

pub(crate) struct ScanSessionManager {
  next_session_id: u64,
  scheduler: ScanScheduler,
  sessions: FxHashMap<u64, ScanSession>,
  scan_owners: FxHashMap<u64, u64>,
}

impl ScanSessionManager {
  pub(crate) fn new(scheduler: ScanScheduler) -> Self {
    Self {
      next_session_id: 1,
      scheduler,
      sessions: FxHashMap::default(),
      scan_owners: FxHashMap::default(),
    }
  }

  #[inline(never)]
  pub(crate) fn clear(&mut self) {
    self.scheduler.clear();
    self.sessions.clear();
    self.scan_owners.clear();
  }

  #[inline(never)]
  pub(crate) fn start_session(
    &mut self,
    manager: &WatcherManager,
    watch_hook: Option<&dyn DirWatchHook>,
    roots: Vec<InternedPath>,
    initial: bool,
    use_watch_hook: bool,
    purpose: ScanSessionPurpose,
  ) -> SessionStartOutcome {
    let session_id = self.next_session_id;
    self.next_session_id += 1;

    let mut scanner = TreeScanner::default();
    let mut pending_scans = 0usize;
    let hook = use_watch_hook.then_some(watch_hook).flatten();

    let scheduler = &mut self.scheduler;
    let scan_owners = &mut self.scan_owners;
    let seeded = scanner.seed_roots(manager, hook, roots, initial, &mut |dir, mode, ancestry| {
      if let Some(req) = try_begin_scan(manager, dir, mode, ancestry) {
        pending_scans += 1;
        scan_owners.insert(req.scan_id, session_id);
        scheduler.enqueue(req);
      }
    });

    if !seeded || pending_scans == 0 {
      return SessionStartOutcome::FinishedImmediately {
        events: scanner.events,
        purpose,
      };
    }

    self.sessions.insert(
      session_id,
      ScanSession {
        scanner,
        pending_scans,
        use_watch_hook,
        purpose,
      },
    );
    SessionStartOutcome::Started
  }

  #[inline(never)]
  pub(crate) fn handle_scan_completed(
    &mut self,
    completed: ScanCompleted,
    manager: &WatcherManager,
    watch_hook: Option<&dyn DirWatchHook>,
  ) -> Option<(ScanSessionPurpose, EventBatch)> {
    self.scheduler.on_finished(completed.scan_id);
    let session_id = self.scan_owners.remove(&completed.scan_id)?;
    if manager.is_closed() {
      self.clear();
      return None;
    }

    let use_watch_hook = self.sessions.get(&session_id)?.use_watch_hook;
    let hook = use_watch_hook.then_some(watch_hook).flatten();
    let dir = completed.dir.clone();
    let applied = apply_scan_completed(manager, completed, hook);

    let session = self.sessions.get_mut(&session_id)?;
    session.pending_scans = session.pending_scans.saturating_sub(1);

    if let Some(mut applied) = applied {
      if let Some(restart_req) = applied.restart.take() {
        session.pending_scans += 1;
        self.scan_owners.insert(restart_req.scan_id, session_id);
        self.scheduler.enqueue(restart_req);
      }
      let scheduler = &mut self.scheduler;
      let scan_owners = &mut self.scan_owners;
      let pending_scans = &mut session.pending_scans;
      session.scanner.ingest_applied(
        manager,
        hook,
        dir,
        applied,
        &mut |child_dir, mode: ScanMode, ancestry: ScanAncestry| {
          if let Some(req) = try_begin_scan(manager, child_dir, mode, ancestry) {
            *pending_scans += 1;
            scan_owners.insert(req.scan_id, session_id);
            scheduler.enqueue(req);
          }
        },
      );
    }

    if session.pending_scans == 0 {
      let finished = self.sessions.remove(&session_id)?;
      return Some((finished.purpose, finished.scanner.events));
    }
    None
  }
}
