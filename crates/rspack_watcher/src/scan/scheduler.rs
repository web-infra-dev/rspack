use std::{collections::VecDeque, sync::Arc};

use tokio::task::JoinHandle;

use super::pipeline::{CancelSignal, ScanCompleted, ScanRequest, run_directory_scan};
use crate::ignored::IgnoredMatcher;

const MAX_CONCURRENT_SCANS: usize = 8;

/// Bounded-concurrency single-directory scan scheduler owned by `WatcherEngine`.
pub(crate) struct ScanScheduler {
  max_concurrency: usize,
  in_flight: Vec<JoinHandle<()>>,
  queue: VecDeque<ScanRequest>,
  #[cfg(feature = "testing")]
  auto_pump: bool,
  ignored: Arc<IgnoredMatcher>,
  follow_symlinks: bool,
  is_polling: bool,
  on_complete: Arc<dyn Fn(ScanCompleted) + Send + Sync>,
  cancel: CancelSignal,
}

impl ScanScheduler {
  pub(crate) fn new(
    ignored: Arc<IgnoredMatcher>,
    follow_symlinks: bool,
    is_polling: bool,
    on_complete: Arc<dyn Fn(ScanCompleted) + Send + Sync>,
  ) -> Self {
    Self {
      max_concurrency: MAX_CONCURRENT_SCANS,
      in_flight: Vec::with_capacity(MAX_CONCURRENT_SCANS),
      queue: VecDeque::new(),
      #[cfg(feature = "testing")]
      auto_pump: true,
      ignored,
      follow_symlinks,
      is_polling,
      on_complete,
      cancel: CancelSignal::new(),
    }
  }

  #[cfg(feature = "testing")]
  pub(crate) fn cancel_signal(&self) -> CancelSignal {
    self.cancel.clone()
  }

  #[cfg(feature = "testing")]
  pub(crate) fn set_auto_pump(&mut self, auto_pump: bool) {
    self.auto_pump = auto_pump;
  }

  #[cfg(feature = "testing")]
  pub(crate) fn set_max_concurrent(&mut self, max: usize) {
    self.max_concurrency = max.max(1);
  }

  #[cfg(feature = "testing")]
  pub(crate) fn take_queued(&mut self) -> Vec<ScanRequest> {
    self.queue.drain(..).collect()
  }

  #[cfg(feature = "testing")]
  pub(crate) fn is_auto_pump(&self) -> bool {
    self.auto_pump
  }

  #[cfg(feature = "testing")]
  pub(crate) fn is_idle(&self) -> bool {
    self.in_flight.iter().all(JoinHandle::is_finished) && self.queue.is_empty()
  }

  pub(crate) fn enqueue(&mut self, request: ScanRequest) {
    if self.cancel.is_cancelled() {
      return;
    }
    self.queue.push_back(request);
    #[cfg(feature = "testing")]
    if !self.auto_pump {
      return;
    }
    self.pump();
  }

  pub(crate) fn on_finished(&mut self) {
    self.in_flight.retain(|h| !h.is_finished());
    self.pump();
  }

  pub(crate) fn clear(&mut self) {
    self.cancel.cancel();
    self.queue.clear();
    for handle in self.in_flight.drain(..) {
      handle.abort();
    }
  }

  pub(crate) fn pump(&mut self) {
    if self.cancel.is_cancelled() {
      self.clear();
      return;
    }
    self.in_flight.retain(|h| !h.is_finished());
    while self.in_flight.len() < self.max_concurrency
      && let Some(req) = self.queue.pop_front()
    {
      let ignored = Arc::clone(&self.ignored);
      let follow_symlinks = self.follow_symlinks;
      let is_polling = self.is_polling;
      let on_complete = Arc::clone(&self.on_complete);
      let cancel = self.cancel.clone();
      self.in_flight.push(tokio::spawn(async move {
        let completed = run_directory_scan(req, ignored, follow_symlinks, is_polling, cancel).await;
        on_complete(completed);
      }));
    }
  }
}

impl Drop for ScanScheduler {
  fn drop(&mut self) {
    self.clear();
  }
}
