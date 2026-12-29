use std::{ffi::c_void, io, ptr, time::Instant};

use windows_sys::Win32::{
  Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE},
  System::Threading::{
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CancelWaitableTimer, CreateWaitableTimerExW, INFINITE,
    RegisterWaitForSingleObject, SetWaitableTimer, TIMER_ALL_ACCESS, UnregisterWaitEx,
    WT_EXECUTEINWAITTHREAD,
  },
};

use super::driver::TOKEN_TIMER;

pub(super) struct OsTimer {
  timer: HANDLE,
  wait_handle: HANDLE,
  waker: *mut mio::Waker,
}

// SAFETY: `OsTimer` is constructed on the caller thread and immediately moved onto the
// dedicated mio timer thread; `HANDLE`s and the pinned `mio::Waker` allocation are thread-safe.
unsafe impl Send for OsTimer {}

impl OsTimer {
  pub(super) fn new(registry: &mio::Registry) -> io::Result<Self> {
    // SAFETY: Win32 handle creation with null security attributes and unnamed timer.
    let mut timer = unsafe {
      CreateWaitableTimerExW(
        ptr::null(),
        ptr::null(),
        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
        TIMER_ALL_ACCESS,
      )
    };
    if timer.is_null() {
      // Fallback for Windows versions older than 1803 without high-resolution waitable timers.
      // SAFETY: Same handle creation without `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`.
      timer = unsafe { CreateWaitableTimerExW(ptr::null(), ptr::null(), 0, TIMER_ALL_ACCESS) };
    }
    if timer.is_null() {
      return Err(io::Error::last_os_error());
    }

    let waker = Box::into_raw(Box::new(mio::Waker::new(registry, TOKEN_TIMER)?));
    let mut wait_handle: HANDLE = ptr::null_mut();
    // SAFETY: `timer` is valid and `waker` outlives the wait registration (unregistered in `Drop`).
    let ok = unsafe {
      RegisterWaitForSingleObject(
        &raw mut wait_handle,
        timer,
        Some(wait_callback),
        waker.cast(),
        INFINITE,
        WT_EXECUTEINWAITTHREAD,
      )
    };
    if ok == 0 {
      let err = io::Error::last_os_error();
      // SAFETY: `timer` was created above and `waker` was never registered.
      unsafe {
        CloseHandle(timer);
        drop(Box::from_raw(waker));
      }
      return Err(err);
    }

    Ok(Self {
      timer,
      wait_handle,
      waker,
    })
  }

  pub(super) fn arm(&mut self, deadline: Option<Instant>) {
    match deadline {
      None => {
        // SAFETY: `self.timer` is a valid waitable timer handle.
        let _ = unsafe { CancelWaitableTimer(self.timer) };
      }
      Some(deadline) => {
        // Negative due time is relative in 100ns units; round up so it never fires early.
        let ticks = deadline
          .saturating_duration_since(Instant::now())
          .as_nanos()
          .div_ceil(100)
          .max(1);
        let due_time = -i64::try_from(ticks).unwrap_or(i64::MAX);
        // SAFETY: `self.timer` is valid and `due_time` points to stack storage for the call.
        let ok =
          unsafe { SetWaitableTimer(self.timer, &raw const due_time, 0, None, ptr::null(), 0) };
        if ok == 0 {
          panic!(
            "failed to arm waitable timer: {}",
            io::Error::last_os_error()
          );
        }
      }
    }
  }

  pub(super) fn clear(&mut self) {}
}

impl Drop for OsTimer {
  fn drop(&mut self) {
    // SAFETY: `INVALID_HANDLE_VALUE` blocks until any in-flight callback has completed.
    if unsafe { UnregisterWaitEx(self.wait_handle, INVALID_HANDLE_VALUE) } != 0 {
      // SAFETY: Callback is unregistered, so `timer` and `waker` can be safely freed.
      unsafe {
        CloseHandle(self.timer);
        drop(Box::from_raw(self.waker));
      }
    }
  }
}

unsafe extern "system" fn wait_callback(param: *mut c_void, _timer_or_wait_fired: bool) {
  // SAFETY: `param` points to the `mio::Waker` owned by `OsTimer`, which stays alive until
  // `UnregisterWaitEx(..., INVALID_HANDLE_VALUE)` completes.
  let waker = unsafe { &*(param as *const mio::Waker) };
  let _ = waker.wake();
}
