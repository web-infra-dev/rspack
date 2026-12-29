use std::{
  future::Future,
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
}

impl Future for Sleep {
  type Output = ();

  fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
    self.inner.as_mut().poll(cx)
  }
}
