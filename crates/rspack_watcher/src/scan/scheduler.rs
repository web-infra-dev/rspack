use std::{collections::VecDeque, sync::Arc};

use futures::future::BoxFuture;
use tokio::task::JoinHandle;

use super::pipeline::{CancelSignal, ScanCompleted, ScanRequest, run_directory_scan};
use crate::ignored::IgnoredMatcher;

pub(crate) const MAX_CONCURRENT_SCANS: usize = 8;

/// Bounded-concurrency single-directory scan scheduler.
pub(crate) struct ScanScheduler {
  max_concurrency: usize,
  in_flight: Vec<(u64, JoinHandle<()>)>,
  queue: VecDeque<ScanRequest>,
  ignored: Arc<IgnoredMatcher>,
  follow_symlinks: bool,
  cancel: CancelSignal,
  on_complete: Arc<dyn Fn(ScanCompleted) + Send + Sync>,
}

impl ScanScheduler {
  pub(crate) fn new(
    ignored: Arc<IgnoredMatcher>,
    follow_symlinks: bool,
    cancel: CancelSignal,
    on_complete: Arc<dyn Fn(ScanCompleted) + Send + Sync>,
  ) -> Self {
    Self {
      max_concurrency: MAX_CONCURRENT_SCANS,
      in_flight: Vec::with_capacity(MAX_CONCURRENT_SCANS),
      queue: VecDeque::new(),
      ignored,
      follow_symlinks,
      cancel,
      on_complete,
    }
  }

  #[cfg(feature = "testing")]
  pub(crate) fn is_idle(&self) -> bool {
    self.in_flight.is_empty() && self.queue.is_empty()
  }

  pub(crate) fn enqueue(&mut self, request: ScanRequest) {
    if self.cancel.is_cancelled() {
      return;
    }
    self.queue.push_back(request);
    self.pump();
  }

  pub(crate) fn on_finished(&mut self, scan_id: u64) {
    if let Some(idx) = self.in_flight.iter().position(|(id, _)| *id == scan_id) {
      self.in_flight.swap_remove(idx);
    }
    self.pump();
  }

  pub(crate) fn clear(&mut self) {
    self.queue.clear();
    for (_, handle) in self.in_flight.drain(..) {
      handle.abort();
    }
  }

  pub(crate) fn pump(&mut self) {
    if self.cancel.is_cancelled() {
      self.clear();
      return;
    }
    while self.in_flight.len() < self.max_concurrency
      && let Some(req) = self.queue.pop_front()
    {
      let scan_id = req.scan_id;
      let ignored = Arc::clone(&self.ignored);
      let follow_symlinks = self.follow_symlinks;
      let cancel = self.cancel.clone();
      let on_complete = Arc::clone(&self.on_complete);
      let fut: BoxFuture<'static, ()> = Box::pin(async move {
        let completed = run_directory_scan(req, ignored, follow_symlinks, cancel).await;
        on_complete(completed);
      });
      self.in_flight.push((scan_id, crate::spawn_boxed(fut)));
    }
  }
}

impl Drop for ScanScheduler {
  fn drop(&mut self) {
    for (_, handle) in self.in_flight.drain(..) {
      handle.abort();
    }
  }
}
