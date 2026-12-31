use std::{
  future::Future,
  pin::pin,
  sync::Arc,
  task::{Context, Poll, Wake, Waker},
  thread::{self, Thread},
  time::{Duration, Instant},
};

use rspack_watcher::testing::{TestSleep, test_sleep, test_sleep_until};

struct ThreadWaker(Thread);

impl Wake for ThreadWaker {
  fn wake(self: Arc<Self>) {
    self.0.unpark();
  }

  fn wake_by_ref(self: &Arc<Self>) {
    self.0.unpark();
  }
}

fn block_on_std<F: Future>(fut: F) -> F::Output {
  let waker = Waker::from(Arc::new(ThreadWaker(thread::current())));
  let mut cx = Context::from_waker(&waker);
  let mut fut = pin!(fut);
  loop {
    match fut.as_mut().poll(&mut cx) {
      Poll::Ready(out) => return out,
      Poll::Pending => thread::park(),
    }
  }
}

#[test]
fn works_without_tokio_runtime() {
  let timeout = Duration::from_millis(5);
  let start = Instant::now();
  block_on_std(test_sleep(timeout));
  let elapsed = start.elapsed();
  assert!(
    elapsed >= timeout,
    "standalone sleep fired early: elapsed={elapsed:?} < timeout={timeout:?}"
  );
}

#[tokio::test]
async fn never_fires_early_across_durations() {
  for ms in [1_u64, 2, 5, 20] {
    let timeout = Duration::from_millis(ms);
    let mut timer: TestSleep = test_sleep_until(Instant::now());
    for iter in 0..5 {
      let start = Instant::now();
      let deadline = start + timeout;
      timer.reset(deadline);
      assert_eq!(timer.deadline(), deadline);
      (&mut timer).await;
      let elapsed = start.elapsed();
      assert!(
        elapsed >= timeout,
        "timer fired early on ms={ms} iter={iter}: elapsed={elapsed:?} < timeout={timeout:?}"
      );
    }
  }
}

#[tokio::test]
async fn shares_driver_and_respects_earlier_deadlines() {
  let long_timeout = Duration::from_millis(80);
  let short_timeout = Duration::from_millis(5);

  let start = Instant::now();
  let long_timer = test_sleep_until(start + long_timeout);
  let short_timer = test_sleep_until(start + short_timeout);

  let (long_done, short_done) = tokio::join!(
    async {
      long_timer.await;
      Instant::now()
    },
    async {
      short_timer.await;
      Instant::now()
    }
  );

  let long_elapsed = long_done.saturating_duration_since(start);
  let short_elapsed = short_done.saturating_duration_since(start);
  assert!(
    short_elapsed >= short_timeout,
    "short timer fired early: {short_elapsed:?}"
  );
  assert!(
    long_elapsed >= long_timeout,
    "long timer fired early: {long_elapsed:?}"
  );
  assert!(
    short_done < long_done,
    "shorter timer ({short_elapsed:?}) did not complete before longer timer ({long_elapsed:?})"
  );
}

#[tokio::test]
async fn cancel_and_reuse_same_timer() {
  let mut timer = test_sleep(Duration::from_millis(500));

  tokio::select! {
    biased;
    _ = &mut timer => {
      panic!("long timer should not finish before yield");
    }
    _ = tokio::task::yield_now() => {}
  }

  let start = Instant::now();
  let short_timeout = Duration::from_millis(5);
  timer.reset(start + short_timeout);
  (&mut timer).await;
  let elapsed = start.elapsed();

  assert!(
    elapsed >= short_timeout,
    "reused timer fired early: {elapsed:?}"
  );
  assert!(
    elapsed < Duration::from_millis(200),
    "reused timer waited for cancelled deadline: {elapsed:?}"
  );
}

#[tokio::test]
async fn drop_earliest_timer_does_not_block_later_timer() {
  let early_timeout = Duration::from_millis(10);
  let later_timeout = Duration::from_millis(25);

  let start = Instant::now();
  let early_timer = test_sleep_until(start + early_timeout);
  let later_timer = test_sleep_until(start + later_timeout);

  let early_handle = tokio::spawn(early_timer);

  tokio::join!(
    async {
      tokio::task::yield_now().await;
      early_handle.abort();
      let _ = early_handle.await;
    },
    later_timer,
  );

  let elapsed = start.elapsed();
  assert!(
    elapsed >= later_timeout,
    "later timer fired early after earlier timer was dropped: {elapsed:?}"
  );
}

#[test]
fn repeated_resets_compact_heap_and_fire_at_final_deadline() {
  let mut timer = test_sleep(Duration::from_millis(500));
  for i in 0_u64..120 {
    timer.reset(Instant::now() + Duration::from_millis(500 + i));
  }

  let timeout = Duration::from_millis(5);
  let start = Instant::now();
  let final_deadline = start + timeout;
  timer.reset(final_deadline);
  block_on_std(&mut timer);

  let now = Instant::now();
  let elapsed = now.saturating_duration_since(start);
  assert!(
    now >= final_deadline,
    "compacted timer fired early: elapsed={elapsed:?} < timeout={timeout:?}"
  );
  assert!(
    elapsed < Duration::from_millis(200),
    "compacted timer waited for stale pre-reset deadline: {elapsed:?}"
  );
}
