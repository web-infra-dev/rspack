use std::sync::{Arc, Mutex, OnceLock, Weak};

use rspack_paths::InternedPath;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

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
            TriggerMessage::Event { path, kind, origin } => {
              let disk_watcher_arc = disk_watcher
                .as_deref()
                .and_then(OnceLock::get)
                .and_then(Weak::upgrade);
              if let Some(resolved) = process_watch_event(
                &manager,
                processor_analyzer.as_ref(),
                &path,
                kind,
                origin,
                disk_watcher_arc.as_ref(),
              )
              .await
              {
                // A queued scan removal may already be a replacement by the time we stat it.
                let recheck = manager.follow_symlinks
                  && match origin {
                    EventOrigin::Disk { .. } | EventOrigin::Injected => true,
                    EventOrigin::Scan => {
                      resolved.dependencies.iter().any(|event| event.kind != kind)
                    }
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

    Self { pending, analyzer }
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
