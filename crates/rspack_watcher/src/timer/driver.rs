use std::{
  cmp::Reverse,
  collections::BinaryHeap,
  future::Future,
  io,
  pin::Pin,
  sync::{Arc, Mutex, OnceLock},
  task::{Context, Poll, Waker},
  time::Instant,
};

use slotmap::{SlotMap, new_key_type};

use super::OsTimer;

pub(super) const TOKEN_WAKE: mio::Token = mio::Token(0);
pub(super) const TOKEN_TIMER: mio::Token = mio::Token(1);

new_key_type! {
  struct TimerKey;
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct Scheduled {
  deadline: Instant,
  key: TimerKey,
  generation: u64,
}

impl Ord for Scheduled {
  fn cmp(&self, other: &Self) -> std::cmp::Ordering {
    self
      .deadline
      .cmp(&other.deadline)
      .then_with(|| self.generation.cmp(&other.generation))
      .then_with(|| self.key.cmp(&other.key))
  }
}

impl PartialOrd for Scheduled {
  fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
    Some(self.cmp(other))
  }
}

struct TimerEntry {
  deadline: Option<Instant>,
  generation: u64,
  waker: Option<Waker>,
}

#[derive(Default)]
struct DriverState {
  entries: SlotMap<TimerKey, TimerEntry>,
  heap: BinaryHeap<Reverse<Scheduled>>,
  armed_deadline: Option<Instant>,
}

struct MioTimerDriver {
  state: Mutex<DriverState>,
  wake_waker: mio::Waker,
}

static DRIVER: OnceLock<Arc<MioTimerDriver>> = OnceLock::new();

fn shared_driver() -> &'static Arc<MioTimerDriver> {
  DRIVER.get_or_init(|| {
    let poll = mio::Poll::new().expect("create mio timer poll");
    let wake_waker =
      mio::Waker::new(poll.registry(), TOKEN_WAKE).expect("create mio timer wakeup waker");
    let os_timer = OsTimer::new(poll.registry()).expect("create OS high-resolution timer");
    let driver = Arc::new(MioTimerDriver {
      state: Mutex::new(DriverState::default()),
      wake_waker,
    });
    let thread_driver = Arc::clone(&driver);
    std::thread::Builder::new()
      .name("rspack-timer".to_string())
      .spawn(move || run_driver_loop(thread_driver, poll, os_timer))
      .expect("spawn shared timer thread");
    driver
  })
}

impl MioTimerDriver {
  fn alloc(&self) -> TimerKey {
    let mut state = self.state.lock().expect("timer driver state poisoned");
    state.entries.insert(TimerEntry {
      deadline: None,
      generation: 0,
      waker: None,
    })
  }

  fn arm(&self, key: TimerKey, deadline: Instant) {
    let should_wake = {
      let mut state = self.state.lock().expect("timer driver state poisoned");
      let entry = &mut state.entries[key];
      entry.generation = entry.generation.wrapping_add(1);
      entry.deadline = Some(deadline);
      entry.waker = None;
      let generation = entry.generation;
      state.heap.push(Reverse(Scheduled {
        deadline,
        key,
        generation,
      }));
      state.armed_deadline.is_none_or(|armed| deadline < armed)
    };
    if should_wake {
      let _ = self.wake_waker.wake();
    }
  }

  fn disarm(&self, key: TimerKey) {
    let mut state = self.state.lock().expect("timer driver state poisoned");
    if let Some(entry) = state.entries.get_mut(key) {
      entry.generation = entry.generation.wrapping_add(1);
      entry.deadline = None;
      entry.waker = None;
    }
  }

  fn poll(&self, key: TimerKey, cx: &mut Context<'_>) -> Poll<()> {
    let mut state = self.state.lock().expect("timer driver state poisoned");
    let entry = &mut state.entries[key];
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

  fn remove(&self, key: TimerKey) {
    let mut state = self.state.lock().expect("timer driver state poisoned");
    state.entries.remove(key);
    if state.heap.len() > state.entries.len().saturating_mul(4).saturating_add(64) {
      let DriverState { entries, heap, .. } = &mut *state;
      heap.retain(|Reverse(item)| {
        entries.get(item.key).is_some_and(|entry| {
          entry.generation == item.generation && entry.deadline == Some(item.deadline)
        })
      });
    }
  }
}

fn drain_expired(state: &mut DriverState, now: Instant, ready: &mut Vec<Waker>) -> Option<Instant> {
  while let Some(&Reverse(item)) = state.heap.peek() {
    let Some(entry) = state.entries.get_mut(item.key) else {
      state.heap.pop();
      continue;
    };
    if entry.generation != item.generation || entry.deadline != Some(item.deadline) {
      state.heap.pop();
      continue;
    }
    if item.deadline <= now {
      state.heap.pop();
      entry.deadline = None;
      if let Some(waker) = entry.waker.take() {
        ready.push(waker);
      }
      continue;
    }
    return Some(item.deadline);
  }
  None
}

fn run_driver_loop(driver: Arc<MioTimerDriver>, mut poll: mio::Poll, mut os_timer: OsTimer) -> ! {
  let mut events = mio::Events::with_capacity(8);
  let mut ready_wakers = Vec::new();
  let mut current_armed: Option<Instant> = None;

  loop {
    let next = {
      let mut state = driver.state.lock().expect("timer driver state poisoned");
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

    for event in &events {
      if event.token() == TOKEN_TIMER {
        os_timer.clear();
        current_armed = None;
      }
    }
  }
}

/// Runtime-agnostic future that completes at `deadline` using the shared `mio` timer thread.
pub struct Sleep {
  deadline: Instant,
  key: Option<TimerKey>,
  armed: bool,
}

impl Sleep {
  pub(super) fn until(deadline: Instant) -> Self {
    let mut sleep = Self {
      deadline,
      key: None,
      armed: false,
    };
    sleep.arm_if_future(deadline);
    sleep
  }

  #[cfg_attr(not(feature = "testing"), allow(dead_code))]
  pub fn deadline(&self) -> Instant {
    self.deadline
  }

  pub fn reset(&mut self, deadline: Instant) {
    self.deadline = deadline;
    if Instant::now() < deadline {
      self.arm_if_future(deadline);
    } else if self.armed {
      if let Some(key) = self.key {
        shared_driver().disarm(key);
      }
      self.armed = false;
    }
  }

  fn arm_if_future(&mut self, deadline: Instant) {
    if Instant::now() < deadline {
      let driver = shared_driver();
      let key = *self.key.get_or_insert_with(|| driver.alloc());
      driver.arm(key, deadline);
      self.armed = true;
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
