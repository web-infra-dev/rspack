use std::{
  io,
  os::fd::{AsRawFd, FromRawFd, OwnedFd},
  ptr,
  sync::Arc,
  time::{Duration, Instant},
};

use mio::{Interest, unix::SourceFd};

use super::driver::TOKEN_TIMER;

const NANOS_PER_SEC: libc::c_long = 1_000_000_000;

pub(super) struct OsTimer {
  fd: OwnedFd,
}

impl OsTimer {
  pub(super) fn new(registry: &mio::Registry, _waker: &Arc<mio::Waker>) -> io::Result<Self> {
    // SAFETY: `timerfd_create` returns either a new owned fd or `-1` with errno set.
    let raw_fd = unsafe {
      libc::timerfd_create(
        libc::CLOCK_MONOTONIC,
        libc::TFD_CLOEXEC | libc::TFD_NONBLOCK,
      )
    };
    if raw_fd == -1 {
      return Err(io::Error::last_os_error());
    }
    // SAFETY: `raw_fd` is newly created and exclusively owned here.
    let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
    let borrowed = fd.as_raw_fd();
    registry.register(&mut SourceFd(&borrowed), TOKEN_TIMER, Interest::READABLE)?;
    Ok(Self { fd })
  }

  pub(super) fn arm(&mut self, deadline: Option<Instant>) {
    let (flags, spec) = match deadline {
      None => (
        0,
        libc::itimerspec {
          it_interval: libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
          },
          it_value: libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
          },
        },
      ),
      Some(deadline) => (
        libc::TFD_TIMER_ABSTIME,
        libc::itimerspec {
          it_interval: libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
          },
          it_value: instant_to_timespec(deadline),
        },
      ),
    };
    // SAFETY: `self.fd` is a valid timerfd and `spec` is initialized.
    let rc = unsafe {
      libc::timerfd_settime(self.fd.as_raw_fd(), flags, &raw const spec, ptr::null_mut())
    };
    if rc == -1 {
      panic!("failed to arm timerfd: {}", io::Error::last_os_error());
    }
  }

  pub(super) fn handle_events(&mut self, events: &mio::Events) -> bool {
    if events.iter().any(|event| event.token() == TOKEN_TIMER) {
      self.clear();
      true
    } else {
      false
    }
  }

  fn clear(&mut self) {
    let mut buf = [0u8; 8];
    loop {
      // SAFETY: `self.fd` is a non-blocking timerfd and `buf` is an 8-byte stack buffer.
      let n = unsafe { libc::read(self.fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
      if n <= 0 {
        break;
      }
    }
  }
}

fn duration_to_timespec(duration: Duration) -> libc::timespec {
  libc::timespec {
    tv_sec: duration.as_secs().try_into().unwrap_or(libc::time_t::MAX),
    // The fractional part is below 1_000_000_000 even on targets with a 32-bit long.
    tv_nsec: duration.subsec_nanos() as libc::c_long,
  }
}

fn instant_to_timespec(deadline: Instant) -> libc::timespec {
  // Read `CLOCK_MONOTONIC` after `Instant::now()` so the resulting deadline is never early.
  let offset = deadline.saturating_duration_since(Instant::now());
  let mut now = libc::timespec {
    tv_sec: 0,
    tv_nsec: 0,
  };
  // SAFETY: `now` is a valid stack `timespec`.
  let rc = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &raw mut now) };
  if rc == -1 {
    panic!(
      "failed to read CLOCK_MONOTONIC: {}",
      io::Error::last_os_error()
    );
  }
  let offset = duration_to_timespec(offset);
  let mut tv_sec = now.tv_sec.saturating_add(offset.tv_sec);
  let mut tv_nsec = now.tv_nsec + offset.tv_nsec;
  if tv_nsec >= NANOS_PER_SEC {
    tv_nsec -= NANOS_PER_SEC;
    tv_sec = tv_sec.saturating_add(1);
  }
  if tv_sec == 0 && tv_nsec == 0 {
    tv_nsec = 1;
  }
  libc::timespec { tv_sec, tv_nsec }
}
