//! High-resolution timers driven by a shared mio thread on supported native platforms.
//! They use the monotonic system clock independently of Tokio's clock and I/O driver.
//! On other targets (including WASM), timers require Tokio's time driver.
use std::time::{Duration, Instant};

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
pub fn sleep(duration: Duration) -> Sleep {
  let deadline = Instant::now()
    .checked_add(duration)
    .expect("timer deadline overflow");
  sleep_until(deadline)
}

/// Returns a timer that completes at or after `deadline`.
pub fn sleep_until(deadline: Instant) -> Sleep {
  Sleep::until(deadline)
}
