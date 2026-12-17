use std::sync::{Arc, Mutex, OnceLock, Weak};

use rspack_paths::InternedPath;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use super::{FsEvent, FsEventKind, ResolvedEvents};
use crate::{
  analyzer::{Analyzer, RecommendedAnalyzer},
  disk_watcher::{DiskWatcher, RecursiveWatch},
  events::{EventOrigin, process_watch_event},
  paths::LogicalPath,
  watcher_manager::WatcherManager,
};

enum TriggerMessage {
  Event {
    path: InternedPath,
    kind: FsEventKind,
    origin: EventOrigin,
    retargeted_links: Box<[LogicalPath]>,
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
  pub(crate) recursive: Option<Arc<RecursiveWatch>>,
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
    let recursive =
      (!crate::USE_DIRECTORY_WATCHES && manager.follow_symlinks && disk_watcher.is_some())
        .then(|| Arc::new(RecursiveWatch::new(&manager)));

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
              retargeted_links,
            } => {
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
                &retargeted_links,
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
      analyzer,
      recursive,
    }
  }

  /// Queues an explicit event from `FsWatcher::trigger_event` without blocking.
  pub fn on_event(&self, path: &InternedPath, kind: FsEventKind) {
    self.analyzer.invalidate_path(path);
    let _ = self.pending.send(TriggerMessage::Event {
      path: path.clone(),
      kind,
      origin: EventOrigin::Injected,
      retargeted_links: Box::default(),
    });
  }

  /// Queues a raw OS watcher event, preserving whether the OS reported a
  /// creation or rename into place.
  pub(crate) fn on_disk_event(
    &self,
    path: &InternedPath,
    kind: FsEventKind,
    appeared: bool,
    from_directory_link: bool,
  ) {
    let _ = self.pending.send(TriggerMessage::Event {
      path: path.clone(),
      kind,
      origin: EventOrigin::Disk {
        appeared,
        from_directory_link,
      },
      retargeted_links: Box::default(),
    });
  }

  /// Queues a change, creation, or removal discovered by `scan.rs`.
  pub(crate) fn on_scanned_event(&self, path: &InternedPath, kind: FsEventKind) {
    let _ = self.pending.send(TriggerMessage::Event {
      path: path.clone(),
      kind,
      origin: EventOrigin::Scan,
      retargeted_links: Box::default(),
    });
  }

  pub(crate) fn on_scanned_removal_after_retarget(
    &self,
    path: &InternedPath,
    links: Vec<LogicalPath>,
  ) {
    let _ = self.pending.send(TriggerMessage::Event {
      path: path.clone(),
      kind: FsEventKind::Remove,
      origin: EventOrigin::Scan,
      retargeted_links: links.into_boxed_slice(),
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
