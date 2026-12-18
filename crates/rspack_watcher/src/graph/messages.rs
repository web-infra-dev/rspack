use std::{sync::mpsc::SyncSender, time::SystemTime};

use rspack_paths::InternedPath;
use tokio::sync::{mpsc, oneshot};

use super::types::{
  DirId, EntryStatOutcome, LiveStatFlags, LogicalKind, ResolvedTargets, ScanOutcome,
};
use crate::{
  EventAggregateHandler, EventHandler, FsEventKind, TimeInfoEntries,
  event_source::OsEvent,
  paths::LogicalPath,
  scan::{
    pipeline::{EntryStatCompleted, ScanCompleted},
    state::ScanMode,
  },
};

#[derive(Clone)]
pub(crate) struct WeakEngineTx(mpsc::WeakUnboundedSender<EngineMsg>);

impl WeakEngineTx {
  pub(crate) fn new(tx: &mpsc::UnboundedSender<EngineMsg>) -> Self {
    Self(tx.downgrade())
  }

  pub(crate) fn send(&self, msg: EngineMsg) {
    if let Some(tx) = self.0.upgrade() {
      let _ = tx.send(msg);
    }
  }
}

#[derive(Debug, Clone)]
pub(crate) struct ResolvedWatchItem {
  pub(crate) kind: LogicalKind,
  pub(crate) logical: LogicalPath,
  pub(crate) resolved: ResolvedTargets,
}

#[derive(Debug)]
pub(crate) struct DirTimeSummary {
  pub(crate) logical_dirs: Vec<LogicalPath>,
  pub(crate) exists: bool,
  pub(crate) safe_time: u64,
}

/// Pure in-memory timestamp snapshot produced on the Actor thread and finalized
/// on the caller thread without blocking the Actor on rare fallback `stat`s.
pub(crate) struct TimeInfoDraft {
  pub(crate) file_timestamps: TimeInfoEntries,
  pub(crate) dir_summaries: Vec<DirTimeSummary>,
  pub(crate) dir_paths: Vec<InternedPath>,
  pub(crate) untracked_files: Vec<(usize, InternedPath)>,
  pub(crate) absent_dirs: Vec<(usize, InternedPath)>,
  pub(crate) non_nested_subdirs: Vec<InternedPath>,
  pub(crate) missing_dir_entries: Vec<InternedPath>,
  pub(crate) follow_symlinks: bool,
}

pub(crate) enum EngineMsg {
  // === FsWatcher public API ===
  Watch {
    files: (Vec<InternedPath>, Vec<InternedPath>),
    directories: (Vec<InternedPath>, Vec<InternedPath>),
    missing: (Vec<InternedPath>, Vec<InternedPath>),
    start_time: SystemTime,
    aggregate_handler: Box<dyn EventAggregateHandler + Send>,
    event_handler: Box<dyn EventHandler + Send>,
    done: oneshot::Sender<()>,
  },
  TriggerInjected {
    path: InternedPath,
    kind: FsEventKind,
  },
  CollectTimeInfo {
    reply: SyncSender<TimeInfoDraft>,
  },
  IndexSizes {
    reply: SyncSender<(usize, usize)>,
  },
  Close {
    done: oneshot::Sender<rspack_error::Result<()>>,
  },

  // === WatchEventSource ===
  Os(OsEvent),

  // === Async / blocking I/O worker completions ===
  WatchItemReady {
    batch_id: u64,
    item: ResolvedWatchItem,
  },
  WatchBatchDone {
    batch_id: u64,
    done: oneshot::Sender<()>,
  },
  LogicalRebindDone {
    kind: LogicalKind,
    logical: LogicalPath,
    seq: u64,
    resolved: ResolvedTargets,
    notify_on_change: bool,
  },
  InjectedResolved {
    path: InternedPath,
    physical: Option<InternedPath>,
    kind: FsEventKind,
    ignored: bool,
  },
  EntryStatCompleted(EntryStatCompleted),
  DirSelfRemoved {
    dir_id: DirId,
  },
  ScanCompleted(ScanCompleted),
  ParentChecked {
    child_id: DirId,
    is_dir: bool,
    is_missing: bool,
  },
  PollTick {
    dir_id: DirId,
  },
  #[cfg(feature = "testing")]
  Inspect(Box<dyn FnOnce(&super::engine::WatcherEngine) + Send>),
  #[cfg(feature = "testing")]
  InspectMut(Box<dyn FnOnce(&mut super::engine::WatcherEngine) + Send>),
}

impl From<(DirId, InternedPath, EntryStatOutcome, LiveStatFlags)> for EntryStatCompleted {
  fn from(value: (DirId, InternedPath, EntryStatOutcome, LiveStatFlags)) -> Self {
    Self {
      dir_id: value.0,
      entry_path: value.1,
      flags: value.3,
      outcome: value.2,
    }
  }
}

impl From<(DirId, u64, ScanMode, ScanOutcome)> for ScanCompleted {
  fn from(value: (DirId, u64, ScanMode, ScanOutcome)) -> Self {
    Self {
      dir_id: value.0,
      scan_id: value.1,
      mode: value.2,
      outcome: value.3,
    }
  }
}
