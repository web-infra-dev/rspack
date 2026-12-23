use notify::RecursiveMode;
use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
use slotmap::SlotMap;

use crate::{
  event_source::{
    OsEvent,
    common::NativeWatchEntry,
    watch_plan::{collect_transitioned_dirs, snapshot_watch_coverage},
  },
  graph::{DirId, OsWatchId},
  paths::normalize_dir_path,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProbeWatchHandle {
  dir_id: DirId,
  watch_id: OsWatchId,
}

/// Computes which previously-covered watched directories are scheduled for
/// incremental rescan across a transition from `before_active` to `after_active`.
pub fn detect_transitioned_rescan_dirs(
  entries: Vec<InternedPath>,
  before_active: Vec<(InternedPath, bool)>,
  after_active: Vec<(InternedPath, bool)>,
) -> Vec<InternedPath> {
  detect_transitioned_rescan_dirs_with_reinstalled(entries, before_active, after_active, Vec::new())
}

pub fn detect_transitioned_rescan_dirs_with_reinstalled(
  entries: Vec<InternedPath>,
  before_active: Vec<(InternedPath, bool)>,
  after_active: Vec<(InternedPath, bool)>,
  reinstalled: Vec<InternedPath>,
) -> Vec<InternedPath> {
  let mut dirs: SlotMap<DirId, InternedPath> = SlotMap::with_key();
  let mut watches: SlotMap<OsWatchId, NativeWatchEntry> = SlotMap::with_key();
  for path in entries {
    let norm = normalize_dir_path(&path);
    let dir_id = dirs.insert(norm.clone());
    watches.insert(NativeWatchEntry {
      dir_id,
      logical_path: norm.clone(),
      canonical_path: norm.clone(),
      watch_path: norm,
      active: true,
    });
  }
  let to_map = |list: Vec<(InternedPath, bool)>| -> InternedPathMap<RecursiveMode> {
    list
      .into_iter()
      .map(|(p, rec)| {
        (
          normalize_dir_path(&p),
          if rec {
            RecursiveMode::Recursive
          } else {
            RecursiveMode::NonRecursive
          },
        )
      })
      .collect()
  };
  let before_map = to_map(before_active);
  let after_map = to_map(after_active);
  let reinstalled_set: InternedPathSet = reinstalled
    .into_iter()
    .map(|p| normalize_dir_path(&p))
    .collect();
  let before = snapshot_watch_coverage(&watches, &before_map);
  let mut out: Vec<InternedPath> =
    collect_transitioned_dirs(&before, &watches, &after_map, &reinstalled_set)
      .into_iter()
      .filter_map(|id| dirs.get(id).cloned())
      .collect();
  out.sort_by(|a, b| a.as_str().cmp(b.as_str()));
  out
}

#[cfg(target_os = "windows")]
type ReducePlanProbeSource = crate::event_source::windows::WindowsEventSource;
#[cfg(not(target_os = "windows"))]
type ReducePlanProbeSource = crate::event_source::macos::MacosEventSource;

pub struct NativeReducePlanProbe {
  source: ReducePlanProbeSource,
  dirs: SlotMap<DirId, OsWatchId>,
  rx: tokio::sync::mpsc::UnboundedReceiver<OsEvent>,
}

impl NativeReducePlanProbe {
  pub fn new(limit: usize) -> Self {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let sink = std::sync::Arc::new(move |ev: OsEvent| {
      let _ = tx.send(ev);
    });
    Self {
      source: ReducePlanProbeSource::with_watch_limit(sink, limit),
      dirs: SlotMap::with_key(),
      rx,
    }
  }

  pub fn acquire(&mut self, dir_path: &InternedPath) -> ProbeWatchHandle {
    use crate::event_source::WatchEventSource;
    let dir_id = self.dirs.insert(OsWatchId::default());
    let watch_id = self.source.acquire(dir_id, dir_path.clone());
    self.dirs[dir_id] = watch_id;
    ProbeWatchHandle { dir_id, watch_id }
  }

  pub fn release(&mut self, handle: ProbeWatchHandle) {
    use crate::event_source::WatchEventSource;
    self.source.release(handle.watch_id);
    self.dirs.remove(handle.dir_id);
  }

  pub fn flush_plan(&mut self) -> rspack_error::Result<()> {
    use crate::event_source::WatchEventSource;
    self
      .source
      .flush_plan()
      .map_err(|mut errs| errs.remove(0).1)
  }

  pub fn watched_paths(&self) -> Vec<InternedPath> {
    use crate::event_source::WatchEventSource;
    self.source.watched_paths()
  }

  pub fn is_covered_by_recursive(&self, handle: ProbeWatchHandle) -> bool {
    use crate::event_source::WatchEventSource;
    self.source.is_covered_by_recursive(handle.watch_id)
  }

  pub async fn recv_entry_for_dir(
    &mut self,
    handle: ProbeWatchHandle,
    timeout: std::time::Duration,
  ) -> Option<(Option<String>, crate::FsEventKind)> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
      let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
      if remaining.is_zero() {
        return None;
      }
      let ev = tokio::time::timeout(remaining, self.rx.recv())
        .await
        .ok()??;
      if let OsEvent::Entry {
        dir_id,
        filename,
        kind,
        ..
      } = ev
        && dir_id == handle.dir_id
        && filename.is_some()
      {
        return Some((filename, kind));
      }
    }
  }

  pub fn drain_rescan_dirs(&mut self) -> Vec<ProbeWatchHandle> {
    let mut out = Vec::new();
    while let Ok(ev) = self.rx.try_recv() {
      if let OsEvent::RescanDirs(dir_ids) = ev {
        for dir_id in dir_ids {
          if let Some(handle) = self
            .dirs
            .get(dir_id)
            .copied()
            .map(|watch_id| ProbeWatchHandle { dir_id, watch_id })
          {
            out.push(handle);
          }
        }
      }
    }
    out
  }

  pub fn close(&mut self) {
    use crate::event_source::WatchEventSource;
    self.source.close();
  }
}
