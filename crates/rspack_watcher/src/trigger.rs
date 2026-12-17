use std::sync::{Arc, Mutex, OnceLock, Weak};

use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::{
  FsEvent, ResolvedEvents,
  analyzer::{Analyzer, RecommendedAnalyzer},
  disk_watcher::DiskWatcher,
  events::{EventOrigin, process_watch_event},
  subscriptions::AttachEvent,
  watcher_manager::WatcherManager,
};

enum TriggerMessage {
  Event { event: FsEvent, origin: EventOrigin },
  Attached(AttachEvent),
}

pub(crate) type Trigger = EventTrigger<RecommendedAnalyzer>;

/// Non-blocking bridge from OS watcher callbacks and scanned discoveries into
/// a dedicated event-processing thread.
///
/// The OS watcher callback hands events over immediately and returns, so slow
/// JS `ignored` predicates or disk `lstat`s never stall the kernel reader thread
/// (`IN_Q_OVERFLOW` on Linux).
pub(crate) struct EventTrigger<A> {
  pending: UnboundedSender<TriggerMessage>,
  pub(crate) analyzer: Arc<A>,
}

impl<A: Analyzer> EventTrigger<A> {
  pub fn new(
    manager: Arc<WatcherManager>,
    tx: UnboundedSender<ResolvedEvents>,
    disk_watcher: Option<Arc<OnceLock<Weak<Mutex<DiskWatcher>>>>>,
  ) -> Self {
    let (pending, mut incoming) = unbounded_channel::<TriggerMessage>();
    let analyzer = Arc::new(A::default());
    let processor_analyzer = Arc::clone(&analyzer);

    crate::spawn_current_thread_runtime(
      "rspack-fs-event-filter",
      Box::pin(async move {
        while let Some(msg) = incoming.recv().await {
          if manager.is_closed() {
            break;
          }
          match msg {
            TriggerMessage::Event { event, origin } => {
              let disk_watcher_arc = disk_watcher
                .as_deref()
                .and_then(OnceLock::get)
                .and_then(Weak::upgrade);
              if let Some(resolved) = process_watch_event(
                &manager,
                processor_analyzer.as_ref(),
                &event,
                origin,
                disk_watcher_arc.as_ref(),
              )
              .await
              {
                // A queued scan removal may already be a replacement by the time we stat it.
                let recheck = manager.follow_symlinks
                  && match origin {
                    EventOrigin::Disk { .. } | EventOrigin::Injected => true,
                    EventOrigin::Scan => resolved
                      .dependencies
                      .iter()
                      .any(|dep| dep.kind != event.kind),
                    EventOrigin::Linked(_) => false,
                  };
                if recheck {
                  // Publish the keys before a callback can start the next watch cycle.
                  manager
                    .pending_rechecks
                    .lock()
                    .expect("pending rechecks poisoned")
                    .extend(resolved.dependencies.iter().map(|event| event.path.clone()));
                }
                let _ = tx.send(resolved);
              }
            }
            TriggerMessage::Attached(AttachEvent { dep, raw, .. }) => {
              let dep = dep.into_interned();
              processor_analyzer.invalidate_path(&dep);
              if raw.path != dep {
                processor_analyzer.invalidate_path(&raw.path);
              }
              let _ = tx.send(ResolvedEvents {
                dependencies: vec![FsEvent::new(dep, raw.kind)],
                raw: vec![raw],
                recovered: Vec::new(),
                context_removal: None,
              });
            }
          }
        }
      }),
    );

    Self { pending, analyzer }
  }

  /// Queues an explicit event from `FsWatcher::trigger_event` without blocking.
  pub fn on_event(&self, event: FsEvent) {
    self.analyzer.invalidate_path(&event.path);
    let _ = self.pending.send(TriggerMessage::Event {
      event,
      origin: EventOrigin::Injected,
    });
  }

  /// Queues a raw OS watcher event, preserving whether the OS reported a
  /// creation or rename into place.
  pub(crate) fn on_disk_event(&self, event: FsEvent, appeared: bool) {
    let _ = self.pending.send(TriggerMessage::Event {
      event,
      origin: EventOrigin::Disk { appeared },
    });
  }

  pub(crate) fn on_scanned_event(&self, event: FsEvent) {
    let _ = self.pending.send(TriggerMessage::Event {
      event,
      origin: EventOrigin::Scan,
    });
  }

  /// Queues a catch-up attach event targeted at a newly attached logical
  /// subscription without re-broadcasting to existing siblings.
  pub(crate) fn on_attached_event(&self, event: AttachEvent) {
    let _ = self.pending.send(TriggerMessage::Attached(event));
  }
}
