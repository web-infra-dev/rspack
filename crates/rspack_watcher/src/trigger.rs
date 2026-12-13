use std::sync::{Arc, Weak};

use rspack_paths::InternedPath;
use tokio::sync::{
  mpsc::{UnboundedReceiver, UnboundedSender, WeakUnboundedSender, unbounded_channel},
  oneshot,
};

use super::{FsEvent, FsEventKind, ResolvedEvents, WatcherOp};
use crate::{
  analyzer::{Analyzer, RecommendedAnalyzer},
  events::{EventOrigin, process_watch_event},
  scan::DirWatchHook,
  subscriptions::SubscriptionState,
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

/// Non-blocking bridge from OS watcher callbacks and scanned discoveries into
/// a dedicated event-processing thread.
///
/// The OS watcher callback hands events over immediately and returns, so slow
/// JS `ignored` predicates or disk `lstat`s never stall the kernel reader thread
/// (`IN_Q_OVERFLOW` on Linux).
pub struct Trigger {
  pending: UnboundedSender<TriggerMessage>,
  pub(crate) analyzer: Arc<RecommendedAnalyzer>,
}

pub(crate) struct TriggerProcessor {
  incoming: UnboundedReceiver<TriggerMessage>,
  analyzer: Arc<RecommendedAnalyzer>,
}

impl TriggerProcessor {
  pub(crate) fn spawn(
    mut self,
    manager: Arc<WatcherManager>,
    tx: UnboundedSender<ResolvedEvents>,
    watch_hook: Option<Weak<dyn DirWatchHook>>,
    symlink_refresh: Option<(Arc<SubscriptionState>, WeakUnboundedSender<WatcherOp>)>,
  ) {
    let processor_analyzer = self.analyzer;

    crate::spawn_current_thread_runtime(
      "rspack-fs-event-filter",
      Box::pin(async move {
        while let Some(msg) = self.incoming.recv().await {
          if manager.is_closed() {
            break;
          }
          match msg {
            TriggerMessage::Event { path, kind, origin } => {
              let hook_arc = watch_hook.as_ref().and_then(Weak::upgrade);
              let symlink_state = symlink_refresh.as_ref().map(|(state, _)| state.as_ref());
              let processed = process_watch_event(
                &manager,
                &processor_analyzer,
                &path,
                kind,
                origin,
                hook_arc.as_deref(),
                symlink_state,
              )
              .await;
              if let Some(refresh_path) = processed.refresh_symlink
                && let Some((_, op_tx)) = symlink_refresh.as_ref()
                && let Some(op_tx) = op_tx.upgrade()
              {
                let (done_tx, done_rx) = oneshot::channel();
                if op_tx
                  .send(WatcherOp::RefreshSymlinks {
                    path: refresh_path,
                    done: done_tx,
                  })
                  .is_ok()
                {
                  let _ = done_rx.await;
                }
              }
              if let Some(resolved) = processed.resolved {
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
  }
}

impl Trigger {
  pub(crate) fn channel() -> (Self, TriggerProcessor) {
    let (pending, incoming) = unbounded_channel::<TriggerMessage>();
    let analyzer = Arc::new(RecommendedAnalyzer::default());
    let processor = TriggerProcessor {
      incoming,
      analyzer: Arc::clone(&analyzer),
    };
    (Self { pending, analyzer }, processor)
  }

  #[cfg(any(test, feature = "testing"))]
  pub(crate) fn new_without_hooks(
    manager: Arc<WatcherManager>,
    tx: UnboundedSender<ResolvedEvents>,
  ) -> Self {
    let (trigger, processor) = Self::channel();
    processor.spawn(manager, tx, None, None);
    trigger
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
