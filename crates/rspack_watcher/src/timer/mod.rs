//! High-resolution timers driven by a shared mio thread on supported native platforms.
//! They use the monotonic system clock independently of Tokio's clock and I/O driver.
//! On other targets (including WASM), timers require Tokio's time driver.
use std::time::Instant;

cfg_if::cfg_if! {
  if #[cfg(any(target_os = "linux", target_os = "macos", windows))] {
    mod driver;
    pub use driver::Sleep;

    #[cfg_attr(target_os = "linux", path = "linux.rs")]
    #[cfg_attr(target_os = "macos", path = "macos.rs")]
    #[cfg_attr(windows, path = "windows.rs")]
    mod platform;
    use platform::OsTimer;
  } else {
    mod tokio_timer;
    pub use tokio_timer::Sleep;
  }
}

/// Returns a timer that expires after `duration`.
///
/// # Panics
/// Panics if the deadline cannot be represented by [`Instant`].
#[cfg(feature = "testing")]
pub fn sleep(duration: std::time::Duration) -> Sleep {
  let deadline = Instant::now()
    .checked_add(duration)
    .expect("timer deadline overflow");
  sleep_until(deadline)
}

/// Returns a timer that completes at or after `deadline`.
pub fn sleep_until(deadline: Instant) -> Sleep {
  Sleep::until(deadline)
}

impl Sleep {
  pub(crate) async fn wait(&mut self) -> std::io::Result<()> {
    std::future::poll_fn(|cx| self.poll_wait(cx)).await
  }
}

#[cfg(feature = "testing")]
impl Future for Sleep {
  type Output = ();

  fn poll(
    mut self: std::pin::Pin<&mut Self>,
    cx: &mut std::task::Context<'_>,
  ) -> std::task::Poll<()> {
    self.poll_wait(cx).map(|result| result.expect("test timer"))
  }
}
