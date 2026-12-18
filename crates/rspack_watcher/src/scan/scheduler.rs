use std::{collections::VecDeque, sync::Arc};

use super::pipeline::{ScanCompleted, ScanRequest, run_directory_scan};
use crate::ignored::IgnoredMatcher;

const MAX_CONCURRENT_SCANS: usize = 8;

/// Bounded-concurrency single-directory scan scheduler owned by `WatcherEngine`.
pub(crate) struct ScanScheduler {
  max_concurrency: usize,
  in_flight: usize,
  queue: VecDeque<ScanRequest>,
  #[cfg(feature = "testing")]
  auto_pump: bool,
  ignored: Arc<IgnoredMatcher>,
  follow_symlinks: bool,
  on_complete: Arc<dyn Fn(ScanCompleted) + Send + Sync>,
}

impl ScanScheduler {
  pub(crate) fn new(
    ignored: Arc<IgnoredMatcher>,
    follow_symlinks: bool,
    on_complete: Arc<dyn Fn(ScanCompleted) + Send + Sync>,
  ) -> Self {
    Self {
      max_concurrency: MAX_CONCURRENT_SCANS,
      in_flight: 0,
      queue: VecDeque::new(),
      #[cfg(feature = "testing")]
      auto_pump: true,
      ignored,
      follow_symlinks,
      on_complete,
    }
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
    self.in_flight == 0 && self.queue.is_empty()
  }

  pub(crate) fn enqueue(&mut self, request: ScanRequest) {
    self.queue.push_back(request);
    #[cfg(feature = "testing")]
    if !self.auto_pump {
      return;
    }
    self.pump();
  }

  pub(crate) fn on_finished(&mut self) {
    self.in_flight = self.in_flight.saturating_sub(1);
    self.pump();
  }

  pub(crate) fn clear(&mut self) {
    self.queue.clear();
  }

  pub(crate) fn pump(&mut self) {
    while self.in_flight < self.max_concurrency
      && let Some(req) = self.queue.pop_front()
    {
      self.in_flight += 1;
      let ignored = Arc::clone(&self.ignored);
      let follow_symlinks = self.follow_symlinks;
      let on_complete = Arc::clone(&self.on_complete);
      tokio::spawn(async move {
        let completed = run_directory_scan(req, ignored, follow_symlinks).await;
        on_complete(completed);
      });
    }
  }
}
