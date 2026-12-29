use std::{
  future::Future,
  io,
  pin::Pin,
  sync::{LazyLock, Mutex},
  task::{Context, Poll, Waker},
  time::Instant,
};

use super::OsTimer;

#[cfg(unix)]
pub(super) const TOKEN_TIMER: mio::Token = mio::Token(1);

enum Slot {
  Vacant,
  Waiting { deadline: Instant, waker: Waker },
  // Keep the index reserved until its Sleep is polled again, reset or dropped.
  Fired,
}

#[derive(Default)]
struct DriverState {
  slots: Vec<Slot>,
  armed_deadline: Option<Instant>,
}

impl DriverState {
  fn register(&mut self, key: Option<usize>, entry: Slot) -> (usize, Slot) {
    if let Some(index) = key.or_else(|| self.slots.iter().position(|s| matches!(s, Slot::Vacant))) {
      (index, std::mem::replace(&mut self.slots[index], entry))
    } else {
      self.slots.push(entry);
      (self.slots.len() - 1, Slot::Vacant)
    }
  }

  fn remove(&mut self, index: usize) -> Slot {
    let previous = std::mem::replace(&mut self.slots[index], Slot::Vacant);
    while matches!(self.slots.last(), Some(Slot::Vacant)) {
      self.slots.pop();
    }
    previous
  }

  fn expire(&mut self, now: Instant, ready: &mut Vec<Waker>) -> Option<Instant> {
    let mut next = None;
    for slot in &mut self.slots {
      let Slot::Waiting { deadline, .. } = slot else {
        continue;
      };
      if *deadline <= now {
        if let Slot::Waiting { waker, .. } = std::mem::replace(slot, Slot::Fired) {
          ready.push(waker);
        }
      } else if next.is_none_or(|earliest| *deadline < earliest) {
        next = Some(*deadline);
      }
    }
    self.armed_deadline = next;
    next
  }
}

struct Driver {
  state: Mutex<DriverState>,
  signal: mio::Waker,
}

static DRIVER: LazyLock<&'static Driver> =
  LazyLock::new(|| Driver::start().expect("initialize shared mio timer"));

impl Driver {
  fn start() -> io::Result<&'static Self> {
    let poll = mio::Poll::new()?;
    let signal = mio::Waker::new(poll.registry(), mio::Token(0))?;
    let driver: &'static Self = Box::leak(Box::new(Self {
      state: Mutex::default(),
      signal,
    }));
    let os_timer = OsTimer::new(poll.registry(), &driver.signal)?;
    let run: Box<dyn FnOnce() + Send> = Box::new(move || driver.run(poll, os_timer));
    std::thread::Builder::new()
      .name("rspack-timer".into())
      .spawn(run)?;
    Ok(driver)
  }

  fn run(&self, mut poll: mio::Poll, mut os_timer: OsTimer) {
    let mut events = mio::Events::with_capacity(8);
    let mut ready = Vec::new();
    let mut armed = None;

    loop {
      let next = self
        .state
        .lock()
        .expect("timer lock")
        .expire(Instant::now(), &mut ready);
      while let Some(waker) = ready.pop() {
        waker.wake();
      }
      if next != armed {
        os_timer.arm(next);
        armed = next;
      }

      match poll.poll(&mut events, None) {
        Ok(()) => {
          if os_timer.handle_events(&events) {
            armed = None;
          }
        }
        Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
        Err(err) => panic!("mio timer poll failed: {err}"),
      }
    }
  }
}

/// A reusable delay. Dropping it cancels the pending wakeup.
#[must_use = "timers do nothing unless polled"]
pub struct Sleep {
  deadline: Instant,
  key: Option<usize>,
}

impl Sleep {
  pub(super) fn until(deadline: Instant) -> Self {
    Self {
      deadline,
      key: None,
    }
  }

  /// Returns the current deadline.
  pub fn deadline(&self) -> Instant {
    self.deadline
  }

  /// Cancels any pending wakeup and sets a new deadline, even after completion.
  pub fn reset(&mut self, deadline: Instant) {
    self.cancel();
    self.deadline = deadline;
  }

  fn cancel(&mut self) {
    if let Some(index) = self.key.take() {
      // A task's destructor may drop another Sleep, so release its waker outside the lock.
      let removed = DRIVER.state.lock().expect("timer lock").remove(index);
      drop(removed);
    }
  }
}

impl Future for Sleep {
  type Output = ();

  fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
    if Instant::now() >= self.deadline {
      self.cancel();
      return Poll::Ready(());
    }

    let entry = Slot::Waiting {
      deadline: self.deadline,
      waker: cx.waker().clone(),
    };
    let (index, previous, notify) = {
      let mut state = DRIVER.state.lock().expect("timer lock");
      let (index, previous) = state.register(self.key, entry);
      let notify = state
        .armed_deadline
        .is_none_or(|armed| self.deadline < armed);
      (index, previous, notify)
    };
    self.key = Some(index);
    drop(previous);
    if notify {
      DRIVER.signal.wake().expect("wake timer thread");
    }
    Poll::Pending
  }
}

impl Drop for Sleep {
  fn drop(&mut self) {
    self.cancel();
  }
}
