use std::time::{Duration, Instant};

#[cfg(any(
  target_os = "linux",
  target_os = "android",
  target_vendor = "apple",
  target_os = "freebsd",
  target_os = "netbsd",
  target_os = "openbsd",
  target_os = "dragonfly",
  windows
))]
mod driver;
#[cfg(any(
  target_vendor = "apple",
  target_os = "freebsd",
  target_os = "netbsd",
  target_os = "openbsd",
  target_os = "dragonfly"
))]
mod kqueue;
#[cfg(any(target_os = "linux", target_os = "android"))]
mod linux;
#[cfg(windows)]
mod windows;

#[cfg(any(
  target_vendor = "apple",
  target_os = "freebsd",
  target_os = "netbsd",
  target_os = "openbsd",
  target_os = "dragonfly"
))]
use kqueue::OsTimer;
#[cfg(any(target_os = "linux", target_os = "android"))]
use linux::OsTimer;
#[cfg(windows)]
use windows::OsTimer;

#[cfg(any(
  target_os = "linux",
  target_os = "android",
  target_vendor = "apple",
  target_os = "freebsd",
  target_os = "netbsd",
  target_os = "openbsd",
  target_os = "dragonfly",
  windows
))]
mod imp {
  pub use super::driver::Sleep;
}

#[cfg(not(any(
  target_os = "linux",
  target_os = "android",
  target_vendor = "apple",
  target_os = "freebsd",
  target_os = "netbsd",
  target_os = "openbsd",
  target_os = "dragonfly",
  windows
)))]
mod imp {
  use std::{
    future::Future,
    pin::Pin,
    task::{Context, Poll},
    time::Instant,
  };

  /// Fallback sleep implementation backed by Tokio's timer on WASM/unsupported targets.
  pub struct Sleep {
    deadline: Instant,
    inner: Pin<Box<tokio::time::Sleep>>,
  }

  impl Sleep {
    pub(super) fn until(deadline: Instant) -> Self {
      Self {
        deadline,
        inner: Box::pin(tokio::time::sleep_until(tokio::time::Instant::from_std(
          deadline,
        ))),
      }
    }

    #[cfg_attr(not(feature = "testing"), allow(dead_code))]
    pub fn deadline(&self) -> Instant {
      self.deadline
    }

    pub fn reset(&mut self, deadline: Instant) {
      self.deadline = deadline;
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
}

pub use imp::Sleep;

#[cfg_attr(not(feature = "testing"), allow(dead_code))]
pub fn sleep(duration: Duration) -> Sleep {
  let deadline = Instant::now()
    .checked_add(duration)
    .unwrap_or_else(|| Instant::now() + Duration::from_secs(86400 * 365 * 30));
  sleep_until(deadline)
}

pub fn sleep_until(deadline: Instant) -> Sleep {
  Sleep::until(deadline)
}
