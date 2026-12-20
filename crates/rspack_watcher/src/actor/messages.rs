use std::{
  sync::{Arc, Condvar, Mutex, PoisonError},
  time::SystemTime,
};

use rspack_paths::InternedPath;
use tokio::sync::{mpsc, oneshot};

#[cfg(feature = "testing")]
use crate::subscriptions::SubscriptionState;
use crate::{
  EventAggregateHandler, EventHandler, FsEventKind,
  event_source::OsEvent,
  events::ProbedAbsentDir,
  scan::pipeline::{EventStatCompleted, ScanCompleted},
  subscriptions::{ResolvedFileLinkUpdate, ResolvedWatchItem},
  watcher_manager::DemoteOutcome,
};

#[derive(Clone)]
pub(crate) struct WeakActorTx(mpsc::WeakUnboundedSender<ActorMsg>);

impl WeakActorTx {
  pub(crate) fn new(tx: &mpsc::UnboundedSender<ActorMsg>) -> Self {
    Self(tx.downgrade())
  }

  #[inline(never)]
  pub(crate) fn send(&self, msg: ActorMsg) -> bool {
    self.0.upgrade().is_some_and(|tx| tx.send(msg).is_ok())
  }
}

pub(crate) struct SyncSender<T> {
  state: Arc<(Mutex<Option<Option<T>>>, Condvar)>,
  sent: bool,
}

pub(crate) struct SyncReceiver<T> {
  state: Arc<(Mutex<Option<Option<T>>>, Condvar)>,
}

pub(crate) fn sync_oneshot<T>() -> (SyncSender<T>, SyncReceiver<T>) {
  let state = Arc::new((Mutex::new(None), Condvar::new()));
  (
    SyncSender {
      state: Arc::clone(&state),
      sent: false,
    },
    SyncReceiver { state },
  )
}

impl<T> SyncSender<T> {
  pub(crate) fn send(mut self, value: T) {
    self.sent = true;
    let (lock, cvar) = &*self.state;
    *lock.lock().unwrap_or_else(PoisonError::into_inner) = Some(Some(value));
    cvar.notify_one();
  }
}

impl<T> Drop for SyncSender<T> {
  fn drop(&mut self) {
    if !self.sent {
      let (lock, cvar) = &*self.state;
      let mut slot = lock.lock().unwrap_or_else(PoisonError::into_inner);
      if slot.is_none() {
        *slot = Some(None);
        cvar.notify_one();
      }
    }
  }
}

impl<T> SyncReceiver<T> {
  pub(crate) fn recv(self) -> Option<T> {
    let (lock, cvar) = &*self.state;
    let mut slot = lock.lock().unwrap_or_else(PoisonError::into_inner);
    loop {
      if let Some(value) = slot.take() {
        return value;
      }
      slot = cvar.wait(slot).unwrap_or_else(PoisonError::into_inner);
    }
  }
}

pub(crate) struct WatchRequest {
  pub(crate) files: (Vec<InternedPath>, Vec<InternedPath>),
  pub(crate) directories: (Vec<InternedPath>, Vec<InternedPath>),
  pub(crate) missing: (Vec<InternedPath>, Vec<InternedPath>),
  pub(crate) start_time: SystemTime,
  pub(crate) event_aggregate_handler: Box<dyn EventAggregateHandler + Send>,
  pub(crate) event_handler: Box<dyn EventHandler + Send>,
  pub(crate) done: oneshot::Sender<()>,
}

pub(crate) enum ActorMsg {
  Watch(Box<WatchRequest>),
  Close {
    done: oneshot::Sender<rspack_error::Result<()>>,
  },
  Os(OsEvent),
  TriggerInjected {
    path: InternedPath,
    kind: FsEventKind,
  },
  CollectTimeInfo {
    reply: SyncSender<(crate::TimeInfoEntries, crate::TimeInfoEntries)>,
  },
  IndexSizes {
    reply: SyncSender<(usize, usize)>,
  },
  WatchItemReady {
    batch_id: u64,
    item: Box<ResolvedWatchItem>,
  },
  WatchBatchDone {
    batch_id: u64,
  },
  PruneDemoteDone {
    outcomes: Vec<DemoteOutcome>,
  },
  FileLinkResolved {
    event_id: u64,
    updates: Vec<ResolvedFileLinkUpdate>,
  },
  InjectedResolved {
    event_id: u64,
    ignored: bool,
    physical: Option<InternedPath>,
  },
  EventStatCompleted(Box<EventStatCompleted>),
  AbsentDirsProbed {
    event_id: u64,
    probed: Vec<ProbedAbsentDir>,
  },
  ScanCompleted(Box<ScanCompleted>),
  #[cfg(feature = "testing")]
  TestingUpdate {
    files: (Vec<InternedPath>, Vec<InternedPath>),
    directories: (Vec<InternedPath>, Vec<InternedPath>),
    missing: (Vec<InternedPath>, Vec<InternedPath>),
    start_time: SystemTime,
    scan_initial: bool,
    done: oneshot::Sender<Vec<InternedPath>>,
  },
  #[cfg(feature = "testing")]
  TestingScan {
    start_time: SystemTime,
  },
  #[cfg(feature = "testing")]
  TestingScanMtimesReady {
    start_ms: u64,
    mtimes: rspack_paths::InternedPathMap<Option<SystemTime>>,
  },
  #[cfg(feature = "testing")]
  TestingScannedChange {
    path: InternedPath,
  },
  #[cfg(feature = "testing")]
  Inspect(Box<dyn FnOnce(&SubscriptionState) + Send>),
  #[cfg(feature = "testing")]
  TestingAnalyze {
    reply: SyncSender<Vec<(InternedPath, notify::RecursiveMode)>>,
  },
  #[cfg(feature = "testing")]
  TestingInvalidatePath {
    path: InternedPath,
    reply: SyncSender<()>,
  },
}
