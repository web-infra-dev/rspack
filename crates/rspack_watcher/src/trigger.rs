use std::sync::{
  Arc, Mutex, OnceLock, Weak,
  atomic::{AtomicBool, Ordering},
};

use rspack_paths::InternedPath;
use tokio::sync::{
  Notify,
  mpsc::{UnboundedSender, unbounded_channel},
};

use super::{FsEvent, FsEventKind, ResolvedEvents};
use crate::{
  analyzer::{Analyzer, RecommendedAnalyzer},
  disk_watcher::DiskWatcher,
  events::{EventOrigin, process_watch_event},
  watcher_manager::WatcherManager,
};

enum TriggerMessage {
  Event {
    path: InternedPath,
    kind: FsEventKind,
    origin: EventOrigin,
  },
  Attached {
    dep: InternedPath,
    raw: InternedPath,
    kind: FsEventKind,
  },
}

struct TriggerHold {
  held: AtomicBool,
  released: Notify,
}

impl TriggerHold {
  fn new() -> Self {
    Self {
      held: AtomicBool::new(false),
      released: Notify::new(),
    }
  }

  fn acquire(self: &Arc<Self>) -> TriggerHoldGuard {
    self.held.store(true, Ordering::Release);
    TriggerHoldGuard {
      hold: Arc::clone(self),
    }
  }

  async fn wait_if_held(&self) {
    loop {
      let notified = self.released.notified();
      tokio::pin!(notified);
      notified.as_mut().enable();
      if !self.held.load(Ordering::Acquire) {
        return;
      }
      notified.await;
    }
  }
}

pub(crate) struct TriggerHoldGuard {
  hold: Arc<TriggerHold>,
}

impl Drop for TriggerHoldGuard {
  fn drop(&mut self) {
    self.hold.held.store(false, Ordering::Release);
    self.hold.released.notify_waiters();
  }
}

/// Non-blocking bridge from OS watcher callbacks and scanned discoveries into
/// a dedicated event-processing thread.
///
/// The OS watcher callback hands events over immediately and returns, so slow
/// JS `ignored` predicates or disk `lstat`s never stall the kernel reader thread
/// (`IN_Q_OVERFLOW` on Linux).
pub struct Trigger {
  pending: UnboundedSender<TriggerMessage>,
  hold: Arc<TriggerHold>,
  pub(crate) analyzer: Arc<RecommendedAnalyzer>,
}

impl Trigger {
  pub fn new(
    manager: Arc<WatcherManager>,
    tx: UnboundedSender<ResolvedEvents>,
    disk_watcher: Option<Arc<OnceLock<Weak<Mutex<DiskWatcher>>>>>,
  ) -> Self {
    let (pending, mut incoming) = unbounded_channel::<TriggerMessage>();
    let hold = Arc::new(TriggerHold::new());
    let processor_hold = Arc::clone(&hold);
    let analyzer = Arc::new(RecommendedAnalyzer::default());
    let processor_analyzer = Arc::clone(&analyzer);

    crate::spawn_current_thread_runtime(
      "rspack-fs-event-filter",
      Box::pin(async move {
        while let Some(msg) = incoming.recv().await {
          if manager.is_closed() {
            break;
          }
          processor_hold.wait_if_held().await;
          if manager.is_closed() {
            break;
          }
          match msg {
            TriggerMessage::Event { path, kind, origin } => {
              let disk_watcher_arc = disk_watcher
                .as_deref()
                .and_then(OnceLock::get)
                .and_then(Weak::upgrade);
              if let Some(resolved) = process_watch_event(
                &manager,
                &processor_analyzer,
                &path,
                kind,
                origin,
                disk_watcher_arc.as_ref(),
              )
              .await
              {
                let _ = tx.send(resolved);
              }
            }
            TriggerMessage::Attached { dep, raw, kind } => {
              processor_analyzer.invalidate_path(&dep);
              if raw != dep {
                processor_analyzer.invalidate_path(&raw);
              }
              let _ = tx.send(ResolvedEvents {
                dependencies: vec![FsEvent { path: dep, kind }],
                raw: vec![FsEvent { path: raw, kind }],
                recovered: Vec::new(),
                context_removal: None,
              });
            }
          }
        }
      }),
    );

    Self {
      pending,
      hold,
      analyzer,
    }
  }

  /// Pause event processing while an initial scan populates directory baselines.
  /// OS callbacks keep pushing into `pending` without blocking.
  pub(crate) fn hold_event_processing(&self) -> TriggerHoldGuard {
    self.hold.acquire()
  }

  /// Queues an explicit event from `FsWatcher::trigger_event` without blocking.
  pub fn on_event(&self, path: &InternedPath, kind: FsEventKind) {
    self.analyzer.invalidate_path(path);
    let _ = self.pending.send(TriggerMessage::Event {
      path: path.clone(),
      kind,
      origin: EventOrigin::Injected,
    });
  }

  /// Queues a raw OS watcher event, preserving whether the OS reported a
  /// creation or rename into place.
  pub(crate) fn on_disk_event(&self, path: &InternedPath, kind: FsEventKind, appeared: bool) {
    let _ = self.pending.send(TriggerMessage::Event {
      path: path.clone(),
      kind,
      origin: EventOrigin::Disk { appeared },
    });
  }

  /// Queues a change, creation, or removal discovered by `scan.rs`.
  pub(crate) fn on_scanned_event(&self, path: &InternedPath, kind: FsEventKind) {
    let _ = self.pending.send(TriggerMessage::Event {
      path: path.clone(),
      kind,
      origin: EventOrigin::Scan,
    });
  }

  /// Queues a catch-up attach event targeted at a newly attached logical
  /// subscription without re-broadcasting to existing siblings.
  pub(crate) fn on_attached_event(&self, dep: InternedPath, raw: InternedPath, kind: FsEventKind) {
    let _ = self
      .pending
      .send(TriggerMessage::Attached { dep, raw, kind });
  }
}
