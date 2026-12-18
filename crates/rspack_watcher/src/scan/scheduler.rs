use std::{collections::VecDeque, future::Future, pin::Pin, sync::Arc, task::Poll};

use futures::future::BoxFuture;
use tokio::task::JoinHandle;

use super::pipeline::{ScanCompleted, ScanRequest, run_directory_scan};
use crate::ignored::IgnoredMatcher;

pub(crate) const MAX_CONCURRENT_SCANS: usize = 8;

/// Bounded-concurrency single-directory scan scheduler.
pub(crate) struct ScanScheduler {
  max_concurrency: usize,
  in_flight: Vec<JoinHandle<ScanCompleted>>,
  queue: VecDeque<ScanRequest>,
  ignored: Arc<IgnoredMatcher>,
  follow_symlinks: bool,
}

impl ScanScheduler {
  pub(crate) fn new(ignored: Arc<IgnoredMatcher>, follow_symlinks: bool) -> Self {
    Self {
      max_concurrency: MAX_CONCURRENT_SCANS,
      in_flight: Vec::with_capacity(MAX_CONCURRENT_SCANS),
      queue: VecDeque::new(),
      ignored,
      follow_symlinks,
    }
  }

  pub(crate) fn is_idle(&self) -> bool {
    self.in_flight.is_empty() && self.queue.is_empty()
  }

  pub(crate) fn enqueue(&mut self, request: ScanRequest) {
    self.queue.push_back(request);
    self.pump();
  }

  pub(crate) fn clear(&mut self) {
    self.queue.clear();
    for handle in self.in_flight.drain(..) {
      handle.abort();
    }
  }

  pub(crate) fn pump(&mut self) {
    while self.in_flight.len() < self.max_concurrency
      && let Some(req) = self.queue.pop_front()
    {
      let ignored = Arc::clone(&self.ignored);
      let follow_symlinks = self.follow_symlinks;
      let fut: BoxFuture<'static, ScanCompleted> =
        Box::pin(run_directory_scan(req, ignored, follow_symlinks));
      self.in_flight.push(tokio::spawn(fut));
    }
  }

  pub(crate) async fn next_completed(&mut self) -> Option<ScanCompleted> {
    loop {
      self.pump();
      if self.in_flight.is_empty() {
        return None;
      }
      let result = std::future::poll_fn(|cx| {
        for idx in 0..self.in_flight.len() {
          if let Poll::Ready(res) = Pin::new(&mut self.in_flight[idx]).poll(cx) {
            self.in_flight.swap_remove(idx);
            return Poll::Ready(res);
          }
        }
        Poll::Pending
      })
      .await;
      self.pump();
      if let Ok(completed) = result {
        return Some(completed);
      }
    }
  }
}

impl Drop for ScanScheduler {
  fn drop(&mut self) {
    for handle in self.in_flight.drain(..) {
      handle.abort();
    }
  }
}
