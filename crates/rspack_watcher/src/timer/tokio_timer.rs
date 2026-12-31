use std::{
  io,
  pin::Pin,
  task::{Context, Poll},
  time::Instant,
};

/// Fallback sleep implementation backed by Tokio's timer on WASM/unsupported targets.
pub struct Sleep {
  inner: Pin<Box<tokio::time::Sleep>>,
}

impl Sleep {
  pub(super) fn until(deadline: Instant) -> Self {
    Self {
      inner: Box::pin(tokio::time::sleep_until(tokio::time::Instant::from_std(
        deadline,
      ))),
    }
  }

  /// Returns the current deadline.
  #[cfg(feature = "testing")]
  pub fn deadline(&self) -> Instant {
    self.inner.deadline().into_std()
  }

  /// Sets a new deadline, even after completion.
  pub fn reset(&mut self, deadline: Instant) {
    self
      .inner
      .as_mut()
      .reset(tokio::time::Instant::from_std(deadline));
  }

  pub(super) fn poll_wait(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
    self.inner.as_mut().poll(cx).map(Ok)
  }
}
