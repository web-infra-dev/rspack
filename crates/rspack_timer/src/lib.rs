//! High-resolution timers driven by a shared mio thread on supported native platforms.
//! They use the monotonic system clock independently of Tokio's clock and I/O driver.
//! On other targets (including WASM), timers require Tokio's time driver.
//!
//! ```
//! # async fn wait() {
//! use std::time::{Duration, Instant};
//!
//! let mut timer = rspack_timer::sleep(Duration::from_millis(5));
//! (&mut timer).await;
//! timer.reset(Instant::now() + Duration::from_millis(1));
//! timer.await;
//! # }
//! ```

use std::time::{Duration, Instant};

cfg_if::cfg_if! {
  if #[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_vendor = "apple",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "dragonfly",
    windows
  ))] {
    mod driver;
    pub use driver::Sleep;

    cfg_if::cfg_if! {
      if #[cfg(any(target_os = "linux", target_os = "android"))] {
        mod linux;
        use linux::OsTimer;
      } else if #[cfg(windows)] {
        mod windows;
        use windows::OsTimer;
      } else {
        mod kqueue;
        use kqueue::OsTimer;
      }
    }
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
