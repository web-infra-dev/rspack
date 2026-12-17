pub(crate) mod native;

use std::sync::Arc;

use rspack_paths::{InternedPath, InternedPathMap};
use slotmap::SlotMap;

use crate::{
  FsEventKind,
  graph::{DirId, OsWatchId},
};

/// Raw OS-level or poll-level notification routed to a specific [`DirId`].
#[derive(Debug, Clone)]
pub(crate) enum OsEvent {
  /// Event for a child entry inside `dir_id`, or `filename: None` when the
  /// directory itself requires a rescan (e.g. Windows nameless event or self-event).
  Entry {
    dir_id: DirId,
    filename: Option<String>,
    kind: FsEventKind,
    appeared: bool,
  },
  /// Watch installation failed or directory became unreachable.
  DirError { dir_id: DirId, gone: bool },
  /// Event stream restarted or overflowed; active directories should rescan.
  RescanAll,
}

pub(crate) trait WatchEventSource: Send {
  fn acquire(&mut self, dir_id: DirId, dir_path: InternedPath) -> OsWatchId;
  fn release(&mut self, id: OsWatchId);
  fn is_covered_by_recursive(&self, id: OsWatchId) -> bool;
  fn flush_plan(&mut self) -> rspack_error::Result<()>;
  fn on_scan_finished(&mut self, _dir_id: DirId) {}
  fn close(&mut self);
  #[cfg(feature = "testing")]
  fn watched_paths(&self) -> Vec<InternedPath>;
}

/// Deterministic in-memory event source for tests that inject `OsEvent` directly.
#[derive(Default)]
pub(crate) struct FakeEventSource {
  entries: SlotMap<OsWatchId, (DirId, InternedPath)>,
  by_path: InternedPathMap<Vec<DirId>>,
}

impl FakeEventSource {
  #[cfg(feature = "testing")]
  pub(crate) fn dirs_for_path(&self, path: &InternedPath) -> &[DirId] {
    self.by_path.get(path).map_or(&[], Vec::as_slice)
  }

  #[cfg(feature = "testing")]
  pub(crate) fn all_dirs(&self) -> Vec<DirId> {
    self.entries.values().map(|(dir_id, _)| *dir_id).collect()
  }
}

impl WatchEventSource for FakeEventSource {
  fn acquire(&mut self, dir_id: DirId, dir_path: InternedPath) -> OsWatchId {
    let id = self.entries.insert((dir_id, dir_path.clone()));
    self.by_path.entry(dir_path).or_default().push(dir_id);
    id
  }

  fn release(&mut self, id: OsWatchId) {
    if let Some((dir_id, path)) = self.entries.remove(id)
      && let Some(dirs) = self.by_path.get_mut(&path)
    {
      dirs.retain(|d| *d != dir_id);
      if dirs.is_empty() {
        self.by_path.remove(&path);
      }
    }
  }

  fn is_covered_by_recursive(&self, _id: OsWatchId) -> bool {
    false
  }

  fn flush_plan(&mut self) -> rspack_error::Result<()> {
    Ok(())
  }

  fn close(&mut self) {
    self.entries.clear();
    self.by_path.clear();
  }

  #[cfg(feature = "testing")]
  fn watched_paths(&self) -> Vec<InternedPath> {
    self.by_path.keys().cloned().collect()
  }
}

pub(crate) type EventSink = Arc<dyn Fn(OsEvent) + Send + Sync>;
