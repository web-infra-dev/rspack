use std::sync::{Arc, Mutex, OnceLock, Weak};

use rspack_paths::InternedPath;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use super::{FsEvent, FsEventKind, ResolvedEvents};
use crate::{
  analyzer::{Analyzer, RecommendedAnalyzer},
  disk_watcher::DiskWatcher,
  events::{EventOrigin, process_watch_event},
  paths::LogicalPath,
  watcher_manager::WatcherManager,
};

enum TriggerMessage {
  Event {
    path: InternedPath,
    kind: FsEventKind,
    origin: EventOrigin,
    retargeted_link: Option<LogicalPath>,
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
            TriggerMessage::Event {
              path,
              kind,
              origin,
              retargeted_link,
            } => {
              let disk_watcher_arc = disk_watcher
                .as_deref()
                .and_then(OnceLock::get)
                .and_then(Weak::upgrade);
              if let Some(mut resolved) = process_watch_event(
                &manager,
                &processor_analyzer,
                &path,
                kind,
                origin,
                disk_watcher_arc.as_ref(),
              )
              .await
              {
                // The link itself changed. Its new target was already absent,
                // but other subscribers still need their initial removals.
                if let Some(link) = retargeted_link {
                  let keep =
                    |ev: &FsEvent| ev.kind != FsEventKind::Remove || &ev.path != link.as_interned();
                  resolved.dependencies.retain(keep);
                  resolved.raw.retain(keep);
                  if resolved.dependencies.is_empty() {
                    continue;
                  }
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
      retargeted_link: None,
    });
  }

  /// Queues a raw OS watcher event, preserving whether the OS reported a
  /// creation or rename into place.
  pub(crate) fn on_disk_event(&self, path: &InternedPath, kind: FsEventKind, appeared: bool) {
    let _ = self.pending.send(TriggerMessage::Event {
      path: path.clone(),
      kind,
      origin: EventOrigin::Disk { appeared },
      retargeted_link: None,
    });
  }

  /// Queues a change, creation, or removal discovered by `scan.rs`.
  pub(crate) fn on_scanned_event(&self, path: &InternedPath, kind: FsEventKind) {
    let _ = self.pending.send(TriggerMessage::Event {
      path: path.clone(),
      kind,
      origin: EventOrigin::Scan,
      retargeted_link: None,
    });
  }

  pub(crate) fn on_scanned_removal_after_retarget(&self, path: &InternedPath, link: &LogicalPath) {
    let _ = self.pending.send(TriggerMessage::Event {
      path: path.clone(),
      kind: FsEventKind::Remove,
      origin: EventOrigin::Scan,
      retargeted_link: Some(link.clone()),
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
