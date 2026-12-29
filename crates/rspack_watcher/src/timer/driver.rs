use std::{
  future::Future,
  io,
  pin::Pin,
  sync::{Mutex, MutexGuard, OnceLock, PoisonError},
  task::{Context, Poll, Waker},
  time::Instant,
};

use super::OsTimer;

pub(super) const TOKEN_WAKE: mio::Token = mio::Token(0);
#[cfg(unix)]
pub(super) const TOKEN_TIMER: mio::Token = mio::Token(1);

struct TimerEntry {
  deadline: Option<Instant>,
  waker: Option<Waker>,
}

#[derive(Default)]
struct DriverState {
  entries: Vec<Option<TimerEntry>>,
  armed_deadline: Option<Instant>,
}

struct MioTimerDriver {
  state: Mutex<DriverState>,
  wake_waker: mio::Waker,
}

static DRIVER: OnceLock<&'static MioTimerDriver> = OnceLock::new();

fn init_driver() -> io::Result<&'static MioTimerDriver> {
  let poll = mio::Poll::new()?;
  let wake_waker = mio::Waker::new(poll.registry(), TOKEN_WAKE)?;
  let driver: &'static MioTimerDriver = Box::leak(Box::new(MioTimerDriver {
    state: Mutex::new(DriverState::default()),
    wake_waker,
  }));
  let os_timer = OsTimer::new(poll.registry(), &driver.wake_waker)?;
  crate::spawn_named_thread(
    "rspack-timer",
    Box::new(move || -> () { run_driver_loop(driver, poll, os_timer) }),
  )?;
  Ok(driver)
}

#[inline(never)]
fn shared_driver() -> &'static MioTimerDriver {
  DRIVER.get_or_init(|| init_driver().expect("initialize shared mio timer"))
}

impl MioTimerDriver {
  fn lock_state(&self) -> MutexGuard<'_, DriverState> {
    self.state.lock().unwrap_or_else(PoisonError::into_inner)
  }

  #[inline(never)]
  fn arm(&self, key: Option<usize>, deadline: Instant) -> usize {
    let (idx, should_wake) = {
      let mut state = self.lock_state();
      let idx = if let Some(idx) = key
        && let Some(Some(entry)) = state.entries.get_mut(idx)
      {
        entry.deadline = Some(deadline);
        entry.waker = None;
        idx
      } else if let Some(idx) = state.entries.iter().position(Option::is_none) {
        state.entries[idx] = Some(TimerEntry {
          deadline: Some(deadline),
          waker: None,
        });
        idx
      } else {
        let idx = state.entries.len();
        state.entries.push(Some(TimerEntry {
          deadline: Some(deadline),
          waker: None,
        }));
        idx
      };
      let should_wake = state.armed_deadline.is_none_or(|armed| deadline < armed);
      (idx, should_wake)
    };
    if should_wake {
      let _ = self.wake_waker.wake();
    }
    idx
  }

  #[inline(never)]
  fn disarm(&self, idx: usize) {
    let mut state = self.lock_state();
    if let Some(Some(entry)) = state.entries.get_mut(idx) {
      entry.deadline = None;
      entry.waker = None;
    }
  }

  #[inline(never)]
  fn poll(&self, idx: usize, cx: &mut Context<'_>) -> Poll<()> {
    let mut state = self.lock_state();
    let Some(Some(entry)) = state.entries.get_mut(idx) else {
      return Poll::Ready(());
    };
    let Some(deadline) = entry.deadline else {
      return Poll::Ready(());
    };
    if Instant::now() >= deadline {
      entry.deadline = None;
      entry.waker = None;
      return Poll::Ready(());
    }
    match &mut entry.waker {
      Some(waker) => waker.clone_from(cx.waker()),
      slot @ None => *slot = Some(cx.waker().clone()),
    }
    Poll::Pending
  }

  #[inline(never)]
  fn remove(&self, idx: usize) {
    let mut state = self.lock_state();
    if let Some(slot) = state.entries.get_mut(idx) {
      *slot = None;
    }
    while matches!(state.entries.last(), Some(None)) {
      state.entries.pop();
    }
  }
}

fn drain_expired(state: &mut DriverState, now: Instant, ready: &mut Vec<Waker>) -> Option<Instant> {
  let mut next: Option<Instant> = None;
  for entry in state.entries.iter_mut().flatten() {
    let Some(deadline) = entry.deadline else {
      continue;
    };
    if deadline <= now {
      entry.deadline = None;
      if let Some(waker) = entry.waker.take() {
        ready.push(waker);
      }
    } else if next.is_none_or(|earliest| deadline < earliest) {
      next = Some(deadline);
    }
  }
  next
}

fn run_driver_loop(
  driver: &'static MioTimerDriver,
  mut poll: mio::Poll,
  mut os_timer: OsTimer,
) -> ! {
  let mut events = mio::Events::with_capacity(8);
  let mut ready_wakers = Vec::new();
  let mut current_armed: Option<Instant> = None;

  loop {
    let next = {
      let mut state = driver.lock_state();
      let now = Instant::now();
      let next = drain_expired(&mut state, now, &mut ready_wakers);
      state.armed_deadline = next;
      next
    };

    while let Some(waker) = ready_wakers.pop() {
      waker.wake();
    }

    if next != current_armed {
      os_timer.arm(next);
      current_armed = next;
    }

    loop {
      match poll.poll(&mut events, None) {
        Ok(()) => break,
        Err(ref err) if err.kind() == io::ErrorKind::Interrupted => {}
        Err(err) => panic!("mio timer poll failed: {err}"),
      }
    }

    if os_timer.handle_events(&events) {
      current_armed = None;
    }
  }
}

/// Runtime-agnostic future that completes at `deadline` using the shared `mio` timer thread.
pub struct Sleep {
  deadline: Instant,
  key: Option<usize>,
  armed: bool,
}

impl Sleep {
  pub(super) fn until(deadline: Instant) -> Self {
    let mut sleep = Self {
      deadline,
      key: None,
      armed: false,
    };
    sleep.reset(deadline);
    sleep
  }

  #[cfg_attr(not(feature = "testing"), allow(dead_code))]
  pub fn deadline(&self) -> Instant {
    self.deadline
  }

  pub fn reset(&mut self, deadline: Instant) {
    self.deadline = deadline;
    if Instant::now() < deadline {
      self.key = Some(shared_driver().arm(self.key, deadline));
      self.armed = true;
    } else if self.armed {
      if let Some(key) = self.key {
        shared_driver().disarm(key);
      }
      self.armed = false;
    }
  }
}

impl Future for Sleep {
  type Output = ();

  fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
    if !self.armed {
      return Poll::Ready(());
    }
    let Some(key) = self.key else {
      self.armed = false;
      return Poll::Ready(());
    };
    let poll = shared_driver().poll(key, cx);
    if poll.is_ready() {
      self.armed = false;
    }
    poll
  }
}

impl Drop for Sleep {
  fn drop(&mut self) {
    if let Some(key) = self.key {
      shared_driver().remove(key);
    }
  }
}
