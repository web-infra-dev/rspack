use rspack_paths::InternedPath;

pub fn reduce_plan_paths(
  paths: Vec<InternedPath>,
  limit: usize,
  mut is_symlink: impl FnMut(&InternedPath) -> bool,
) -> Vec<(InternedPath, bool, Vec<InternedPath>)> {
  let input = paths
    .into_iter()
    .enumerate()
    .map(|(idx, p)| (p, vec![idx]))
    .collect();
  crate::event_source::reduce_plan::reduce_plan(input, limit, |p| is_symlink(p))
    .into_iter()
    .map(|planned| {
      let mut covered: Vec<InternedPath> = planned.items.into_iter().map(|(_, p)| p).collect();
      covered.sort_by(|a, b| a.as_str().cmp(b.as_str()));
      covered.dedup();
      (planned.root, planned.recursive, covered)
    })
    .collect()
}

#[derive(Clone, Copy)]
pub struct ProbeWatchHandle {
  dir_id: crate::graph::DirId,
  watch_id: crate::graph::OsWatchId,
}

#[cfg(target_os = "windows")]
type ReducePlanProbeSource = crate::event_source::windows::WindowsEventSource;
#[cfg(not(target_os = "windows"))]
type ReducePlanProbeSource = crate::event_source::macos::MacosEventSource;

pub struct NativeReducePlanProbe {
  source: ReducePlanProbeSource,
  dirs: slotmap::SlotMap<crate::graph::DirId, ()>,
  rx: tokio::sync::mpsc::UnboundedReceiver<crate::event_source::OsEvent>,
}

impl NativeReducePlanProbe {
  pub fn new(limit: usize) -> Self {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let sink = std::sync::Arc::new(move |ev: crate::event_source::OsEvent| {
      let _ = tx.send(ev);
    });
    Self {
      source: ReducePlanProbeSource::with_watch_limit(sink, limit),
      dirs: slotmap::SlotMap::with_key(),
      rx,
    }
  }

  pub fn acquire(&mut self, dir_path: &InternedPath) -> ProbeWatchHandle {
    use crate::event_source::WatchEventSource;
    let dir_id = self.dirs.insert(());
    let watch_id = self.source.acquire(dir_id, dir_path.clone());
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
      if let crate::event_source::OsEvent::Entry {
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

  pub fn close(&mut self) {
    use crate::event_source::WatchEventSource;
    self.source.close();
  }
}
