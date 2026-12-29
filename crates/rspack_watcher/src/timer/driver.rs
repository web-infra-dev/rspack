use std::{
  collections::BinaryHeap,
  future::Future,
  io,
  pin::Pin,
  sync::{Mutex, MutexGuard, OnceLock, PoisonError},
  task::{Context, Poll, Waker},
  time::Instant,
};

use slotmap::{SlotMap, new_key_type};

use super::OsTimer;

pub(super) const TOKEN_WAKE: mio::Token = mio::Token(0);
#[cfg(unix)]
pub(super) const TOKEN_TIMER: mio::Token = mio::Token(1);

const COMPACT_HEAP_BASE: usize = 64;

new_key_type! {
  struct TimerKey;
}

#[derive(Clone, Copy)]
struct Scheduled {
  deadline: Instant,
  key: TimerKey,
  generation: u64,
}

impl PartialEq for Scheduled {
  fn eq(&self, other: &Self) -> bool {
    self.deadline == other.deadline
  }
}

impl Eq for Scheduled {}

impl Ord for Scheduled {
  fn cmp(&self, other: &Self) -> std::cmp::Ordering {
    // Reverse comparison so `BinaryHeap` acts as a min-heap without `Reverse`.
    other.deadline.cmp(&self.deadline)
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
  heap: BinaryHeap<Scheduled>,
  armed_deadline: Option<Instant>,
}

struct MioTimerDriver {
  state: Mutex<DriverState>,
  wake_waker: mio::Waker,
}

static DRIVER: OnceLock<&'static MioTimerDriver> = OnceLock::new();

#[inline(never)]
fn shared_driver() -> &'static MioTimerDriver {
  DRIVER.get_or_init(|| {
    let poll = mio::Poll::new().expect("create mio timer poll");
    let wake_waker =
      mio::Waker::new(poll.registry(), TOKEN_WAKE).expect("create mio timer wakeup waker");
    let driver: &'static MioTimerDriver = Box::leak(Box::new(MioTimerDriver {
      state: Mutex::new(DriverState::default()),
      wake_waker,
    }));
    let os_timer =
      OsTimer::new(poll.registry(), &driver.wake_waker).expect("create OS high-resolution timer");
    std::thread::Builder::new()
      .name("rspack-timer".to_string())
      .spawn(move || -> () { run_driver_loop(driver, poll, os_timer) })
      .expect("spawn shared timer thread");
    driver
  })
}

fn needs_compaction(state: &DriverState) -> bool {
  state.heap.len()
    > state
      .entries
      .len()
      .saturating_mul(4)
      .saturating_add(COMPACT_HEAP_BASE)
}

#[cold]
#[inline(never)]
fn compact_heap(state: &mut DriverState) {
  state.heap.clear();
  for (key, entry) in &state.entries {
    if let Some(deadline) = entry.deadline {
      state.heap.push(Scheduled {
        deadline,
        key,
        generation: entry.generation,
      });
    }
  }
}

impl MioTimerDriver {
  fn lock_state(&self) -> MutexGuard<'_, DriverState> {
    self.state.lock().unwrap_or_else(PoisonError::into_inner)
  }

  #[inline(never)]
  fn arm(&self, key: Option<TimerKey>, deadline: Instant) -> TimerKey {
    let (key, should_wake) = {
      let mut state = self.lock_state();
      let key = key.unwrap_or_else(|| {
        state.entries.insert(TimerEntry {
          deadline: None,
          generation: 0,
          waker: None,
        })
      });
      let entry = &mut state.entries[key];
      entry.generation = entry.generation.wrapping_add(1);
      entry.deadline = Some(deadline);
      entry.waker = None;
      let generation = entry.generation;
      state.heap.push(Scheduled {
        deadline,
        key,
        generation,
      });
      if needs_compaction(&state) {
        compact_heap(&mut state);
      }
      let should_wake = state.armed_deadline.is_none_or(|armed| deadline < armed);
      (key, should_wake)
    };
    if should_wake {
      let _ = self.wake_waker.wake();
    }
    key
  }

  #[inline(never)]
  fn disarm(&self, key: TimerKey) {
    let mut state = self.lock_state();
    if let Some(entry) = state.entries.get_mut(key) {
      entry.generation = entry.generation.wrapping_add(1);
      entry.deadline = None;
      entry.waker = None;
    }
  }

  #[inline(never)]
  fn poll(&self, key: TimerKey, cx: &mut Context<'_>) -> Poll<()> {
    let mut state = self.lock_state();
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

  #[inline(never)]
  fn remove(&self, key: TimerKey) {
    let mut state = self.lock_state();
    state.entries.remove(key);
    if state.entries.is_empty() {
      state.heap.clear();
    } else if needs_compaction(&state) {
      compact_heap(&mut state);
    }
  }
}

fn drain_expired(state: &mut DriverState, now: Instant, ready: &mut Vec<Waker>) -> Option<Instant> {
  while let Some(&item) = state.heap.peek() {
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
      self.key = Some(shared_driver().arm(self.key, deadline));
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
