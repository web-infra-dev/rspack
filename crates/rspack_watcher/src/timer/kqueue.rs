use std::{
  io,
  os::fd::{AsRawFd, FromRawFd, OwnedFd},
  ptr,
  time::Instant,
};

use mio::{Interest, unix::SourceFd};

use super::driver::TOKEN_TIMER;

const TIMER_IDENT: usize = 1;

pub(super) struct OsTimer {
  fd: OwnedFd,
}

impl OsTimer {
  pub(super) fn new(registry: &mio::Registry, _waker: &'static mio::Waker) -> io::Result<Self> {
    // SAFETY: `kqueue()` takes no arguments and returns a new fd or `-1`.
    let raw_fd = unsafe { libc::kqueue() };
    if raw_fd == -1 {
      return Err(io::Error::last_os_error());
    }
    // SAFETY: `raw_fd` is newly created and exclusively owned here.
    let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
    // SAFETY: `fd` is a valid kqueue descriptor.
    if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } == -1 {
      return Err(io::Error::last_os_error());
    }
    let borrowed = fd.as_raw_fd();
    registry.register(&mut SourceFd(&borrowed), TOKEN_TIMER, Interest::READABLE)?;
    Ok(Self { fd })
  }

  pub(super) fn arm(&mut self, deadline: Option<Instant>) {
    let kq = self.fd.as_raw_fd();
    let delete = [timer_event(libc::EV_DELETE, 0, 0)];
    // SAFETY: deleting a non-existent or already-fired EV_ONESHOT timer returns ENOENT, which is expected.
    let _ = unsafe { libc::kevent(kq, delete.as_ptr(), 1, ptr::null_mut(), 0, ptr::null()) };

    let Some(deadline) = deadline else {
      return;
    };

    let add = [build_timer_event(deadline)];
    // SAFETY: `kq` is valid and `add` contains one initialized `kevent`.
    let rc = unsafe { libc::kevent(kq, add.as_ptr(), 1, ptr::null_mut(), 0, ptr::null()) };
    if rc == -1 {
      panic!("failed to arm kqueue timer: {}", io::Error::last_os_error());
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
    let kq = self.fd.as_raw_fd();
    let mut events = [timer_event(0, 0, 0)];
    let immediate = libc::timespec {
      tv_sec: 0,
      tv_nsec: 0,
    };
    loop {
      // SAFETY: `kq` is valid, `events` holds 1 slot, and `immediate` prevents blocking.
      let n = unsafe {
        libc::kevent(
          kq,
          ptr::null(),
          0,
          events.as_mut_ptr(),
          1,
          &raw const immediate,
        )
      };
      if n <= 0 {
        break;
      }
    }
  }
}

#[allow(trivial_numeric_casts)]
fn timer_event(flags: u16, fflags: u32, data: u128) -> libc::kevent {
  // SAFETY: `libc::kevent` is a plain C struct where zero-initialization is valid.
  let mut ev: libc::kevent = unsafe { std::mem::zeroed() };
  ev.ident = TIMER_IDENT as _;
  ev.filter = libc::EVFILT_TIMER;
  ev.flags = flags as _;
  ev.fflags = fflags;
  ev.data = data.try_into().unwrap_or(isize::MAX as _);
  ev
}

#[cfg(target_vendor = "apple")]
#[allow(deprecated)]
fn build_timer_event(deadline: Instant) -> libc::kevent {
  static TIMEBASE: std::sync::OnceLock<(u128, u128)> = std::sync::OnceLock::new();
  let &(numerator, denominator) = TIMEBASE.get_or_init(|| {
    let mut ti = std::mem::MaybeUninit::<libc::mach_timebase_info>::uninit();
    // SAFETY: `ti` points to valid uninitialized storage for `mach_timebase_info`.
    let rc = unsafe { libc::mach_timebase_info(ti.as_mut_ptr()) };
    assert_eq!(rc, 0, "mach_timebase_info failed");
    // SAFETY: `mach_timebase_info` succeeded and initialized `ti`.
    let ti = unsafe { ti.assume_init() };
    (u128::from(ti.numer), u128::from(ti.denom))
  });

  // Read `mach_absolute_time` after `Instant::now()` and round up so the timer never fires early.
  let offset = deadline.saturating_duration_since(Instant::now());
  // SAFETY: `mach_absolute_time` has no preconditions.
  let now = u128::from(unsafe { libc::mach_absolute_time() });
  let ticks = now + (offset.as_nanos() * denominator).div_ceil(numerator);

  timer_event(
    libc::EV_ADD | libc::EV_ONESHOT,
    libc::NOTE_MACHTIME | libc::NOTE_CRITICAL | libc::NOTE_ABSOLUTE,
    ticks,
  )
}

#[cfg(not(target_vendor = "apple"))]
fn build_timer_event(deadline: Instant) -> libc::kevent {
  let nanos = deadline
    .saturating_duration_since(Instant::now())
    .as_nanos()
    .max(1);
  timer_event(libc::EV_ADD | libc::EV_ONESHOT, libc::NOTE_NSECONDS, nanos)
}
