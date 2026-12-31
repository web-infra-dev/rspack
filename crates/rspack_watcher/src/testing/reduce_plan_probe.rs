use rspack_paths::InternedPath;
use slotmap::SlotMap;

use crate::{
  event_source::OsEvent,
  graph::{DirId, OsWatchId},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProbeWatchHandle {
  dir_id: DirId,
  watch_id: OsWatchId,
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
    #[cfg(target_os = "windows")]
    let source = ReducePlanProbeSource::with_watch_limit(sink, limit);
    #[cfg(not(target_os = "windows"))]
    let source = {
      let _ = limit;
      ReducePlanProbeSource::new(sink)
    };
    Self {
      source,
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
      .map_err(|mut errs| errs.remove(0).into_error())
  }

  pub fn watched_paths(&self) -> Vec<InternedPath> {
    use crate::event_source::WatchEventSource;
    self.source.watched_paths()
  }

  #[cfg(not(target_os = "windows"))]
  pub fn is_plan_dirty(&self) -> bool {
    self.source.is_plan_dirty()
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
