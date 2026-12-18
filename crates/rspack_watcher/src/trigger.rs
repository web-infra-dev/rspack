use std::sync::{Arc, OnceLock, Weak};

use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::{
  FsEvent, ResolvedEvents,
  analyzer::{Analyzer, RecommendedAnalyzer},
  event_source::{EventSink, OsEvent, WeakEventSource},
  events::{EventOrigin, process_watch_event},
  paths::LogicalPath,
  subscriptions::AttachEvent,
  watcher_manager::WatcherManager,
};

enum TriggerMessage {
  Event {
    event: FsEvent,
    origin: EventOrigin,
    retargeted_links: Box<[LogicalPath]>,
  },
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
    event_source: Option<Arc<OnceLock<WeakEventSource>>>,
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
            TriggerMessage::Event {
              event,
              origin,
              retargeted_links,
            } => {
              let event_source_arc = event_source
                .as_deref()
                .and_then(OnceLock::get)
                .and_then(Weak::upgrade);
              if let Some(resolved) = process_watch_event(
                &manager,
                processor_analyzer.as_ref(),
                &event,
                origin,
                event_source_arc.as_ref(),
                &retargeted_links,
              )
              .await
              {
                let _ = tx.send(resolved);
              }
            }
            TriggerMessage::Attached(AttachEvent { dep, raw }) => {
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

  pub(crate) fn event_sink(self: &Arc<Self>) -> EventSink {
    let trigger = Arc::clone(self);
    Arc::new(move |event| trigger.on_os_event(event))
  }

  pub(crate) fn on_os_event(&self, event: OsEvent) {
    match event {
      OsEvent::Path {
        event,
        appeared,
        invalidate_analyzer,
      } => {
        if invalidate_analyzer {
          self.analyzer.invalidate_path(&event.path);
        }
        self.on_disk_event(event, appeared);
      }
      OsEvent::RescanAll => {
        self.analyzer.invalidate_all();
      }
    }
  }

  /// Queues an explicit event from `FsWatcher::trigger_event` without blocking.
  pub fn on_event(&self, event: FsEvent) {
    self.analyzer.invalidate_path(&event.path);
    let _ = self.pending.send(TriggerMessage::Event {
      event,
      origin: EventOrigin::Injected,
      retargeted_links: Box::default(),
    });
  }

  /// Queues a raw OS watcher event, preserving whether the OS reported a
  /// creation or rename into place.
  pub(crate) fn on_disk_event(&self, event: FsEvent, appeared: bool) {
    let _ = self.pending.send(TriggerMessage::Event {
      event,
      origin: EventOrigin::Disk { appeared },
      retargeted_links: Box::default(),
    });
  }

  pub(crate) fn on_scanned_event(&self, event: FsEvent, retargeted_links: Vec<LogicalPath>) {
    let _ = self.pending.send(TriggerMessage::Event {
      event,
      origin: EventOrigin::Scan,
      retargeted_links: retargeted_links.into_boxed_slice(),
    });
  }

  /// Queues a catch-up attach event targeted at a newly attached logical
  /// subscription without re-broadcasting to existing siblings.
  pub(crate) fn on_attached_event(&self, event: AttachEvent) {
    let _ = self.pending.send(TriggerMessage::Attached(event));
  }
}
