use std::sync::Arc;

use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::{
  FsEvent, ResolvedEvents,
  analyzer::Analyzer,
  event_source::{EventSink, OsEvent},
  events::{EventOrigin, process_watch_event},
  paths::LogicalPath,
  watcher_manager::WatcherManager,
};

enum TriggerMessage {
  Event {
    event: FsEvent,
    origin: EventOrigin,
    retargeted_links: Box<[LogicalPath]>,
  },
}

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
  pub fn new(manager: Arc<WatcherManager>, tx: UnboundedSender<ResolvedEvents>) -> Self {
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
              if let Some(resolved) = process_watch_event(
                &manager,
                processor_analyzer.as_ref(),
                &event,
                origin,
                None,
                &retargeted_links,
              )
              .await
              {
                let _ = tx.send(resolved);
              }
            }
          }
        }
      }),
      None,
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
}
