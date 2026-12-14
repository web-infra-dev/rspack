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
  #[cfg(target_os = "linux")]
  RescanParentWatches,
  CheckParentSubscription(InternedPath),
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
          let disk = disk_watcher
            .as_deref()
            .and_then(OnceLock::get)
            .and_then(Weak::upgrade);
          let resolved = match msg {
            TriggerMessage::CheckParentSubscription(child) => {
              crate::events::check_parent_subscription(
                &manager,
                &processor_analyzer,
                &child,
                disk.as_ref(),
              )
              .await
            }
            #[cfg(target_os = "linux")]
            TriggerMessage::RescanParentWatches => {
              recheck_revoked_parents(&manager, disk.as_ref(), rspack_paths::Utf8Path::new("/"));
              None
            }
            TriggerMessage::Event { path, kind, origin } => {
              #[cfg(target_os = "linux")]
              if kind == FsEventKind::Remove && matches!(origin, EventOrigin::Disk { .. }) {
                recheck_revoked_parents(&manager, disk.as_ref(), &path);
              }
              process_watch_event(
                &manager,
                &processor_analyzer,
                &path,
                kind,
                origin,
                disk.as_ref(),
              )
              .await
            }
            TriggerMessage::Attached { dep, raw, kind } => {
              processor_analyzer.invalidate_path(&dep);
              if raw != dep {
                processor_analyzer.invalidate_path(&raw);
              }
              Some(ResolvedEvents {
                dependencies: vec![FsEvent { path: dep, kind }],
                raw: vec![FsEvent { path: raw, kind }],
                recovered: Vec::new(),
                context_removal: None,
              })
            }
          };
          if let Some(events) = resolved {
            let _ = tx.send(events);
          }
        }
      }),
    );

    Self { pending, analyzer }
  }

  pub(crate) fn on_rescan(&self) {
    self.analyzer.invalidate_all();
    #[cfg(target_os = "linux")]
    let _ = self.pending.send(TriggerMessage::RescanParentWatches);
  }

  pub(crate) fn check_parent_subscription(&self, child: InternedPath) {
    let _ = self
      .pending
      .send(TriggerMessage::CheckParentSubscription(child));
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

#[cfg(target_os = "linux")]
fn recheck_revoked_parents(
  manager: &WatcherManager,
  disk: Option<&Arc<Mutex<DiskWatcher>>>,
  path: &rspack_paths::Utf8Path,
) {
  let Some(disk) = disk else { return };
  let revoked = disk
    .lock()
    .expect("lock disk watcher")
    .invalidate_parent_watches(path);
  for parent in revoked {
    for child in manager.waiting_children(&parent) {
      manager.check_parent_subscription(child);
    }
  }
}
