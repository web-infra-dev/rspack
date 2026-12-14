use std::sync::{Arc, Mutex, OnceLock, Weak};

use rspack_paths::InternedPath;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use super::{FsEvent, FsEventKind, ResolvedEvents};
use crate::{
  analyzer::{Analyzer, RecommendedAnalyzer},
  disk_watcher::DiskWatcher,
  events::{EventOrigin, process_watch_event},
  scan::ScannedEvent,
  watcher_manager::WatcherManager,
};

enum TriggerMessage {
  Event {
    path: InternedPath,
    kind: FsEventKind,
    origin: EventOrigin,
  },
  Resolved {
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

impl Trigger {
  pub fn new(
    manager: Arc<WatcherManager>,
    tx: UnboundedSender<ResolvedEvents>,
    disk_watcher: Option<Arc<OnceLock<Weak<Mutex<DiskWatcher>>>>>,
  ) -> Self {
    let (pending, mut incoming) = unbounded_channel::<TriggerMessage>();
    let analyzer = Arc::new(RecommendedAnalyzer::default());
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
            TriggerMessage::Resolved { dep, raw, kind } => {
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

  pub(crate) fn on_scan_result(&self, event: ScannedEvent) {
    match event {
      ScannedEvent::Entry { path, kind } => self.on_scanned_event(&path, kind),
      ScannedEvent::RemovedFile(logical) => {
        let path = logical.into_interned();
        self.on_resolved_event(path.clone(), path, FsEventKind::Remove);
      }
    }
  }

  /// Queues a change, creation, or removal discovered by `scan.rs`.
  pub(crate) fn on_scanned_event(&self, path: &InternedPath, kind: FsEventKind) {
    let _ = self.pending.send(TriggerMessage::Event {
      path: path.clone(),
      kind,
      origin: EventOrigin::Scan,
    });
  }

  /// The logical dependency is already known. Do not resolve it as a disk path again.
  pub(crate) fn on_resolved_event(&self, dep: InternedPath, raw: InternedPath, kind: FsEventKind) {
    let _ = self
      .pending
      .send(TriggerMessage::Resolved { dep, raw, kind });
  }
}
