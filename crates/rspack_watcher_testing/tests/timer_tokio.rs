#![cfg(any(
  target_os = "linux",
  target_os = "android",
  target_vendor = "apple",
  target_os = "freebsd",
  target_os = "netbsd",
  target_os = "openbsd",
  target_os = "dragonfly",
  windows
))]

use std::{
  pin::Pin,
  sync::Arc,
  task::{Context, Wake, Waker},
  time::{Duration, Instant},
};

use rspack_watcher::testing::{
  TestSleep as Sleep, test_sleep as sleep, test_sleep_until as sleep_until,
};

#[test]
#[should_panic(expected = "timer deadline overflow")]
fn rejects_unrepresentable_deadlines() {
  drop(sleep(Duration::MAX));
}

#[test]
fn works_with_only_the_tokio_executor() {
  let runtime = tokio::runtime::Builder::new_current_thread()
    .build()
    .expect("build executor");
  let deadline = Instant::now() + Duration::from_millis(5);
  let timer = sleep_until(deadline);
  runtime.block_on(async {
    let task = tokio::spawn(timer);
    task.await.expect("timer task");
    assert!(Instant::now() >= deadline);
  });
}

struct UnexpectedWake;

impl Wake for UnexpectedWake {
  fn wake(self: Arc<Self>) {
    panic!("cancelled timer woke its task");
  }
}

fn register(timer: &mut Sleep, notify: &Arc<UnexpectedWake>) {
  let waker = Waker::from(Arc::clone(notify));
  assert!(
    Pin::new(timer)
      .poll(&mut Context::from_waker(&waker))
      .is_pending()
  );
}

#[test]
fn releases_wakers_on_repoll_reset_and_drop() {
  let first = Arc::new(UnexpectedWake);
  let second = Arc::new(UnexpectedWake);
  let mut timer = sleep(Duration::from_secs(60));
  register(&mut timer, &first);
  assert_eq!(Arc::strong_count(&first), 2);
  register(&mut timer, &second);
  assert_eq!(Arc::strong_count(&first), 1);
  timer.reset(Instant::now() + Duration::from_secs(120));
  assert_eq!(Arc::strong_count(&second), 1);
  register(&mut timer, &first);
  drop(timer);
  assert_eq!(Arc::strong_count(&first), 1);
}

#[test]
fn reset_pending_timer_and_reuse_after_completion() {
  let runtime = tokio::runtime::Builder::new_current_thread()
    .build()
    .expect("build executor");
  runtime.block_on(async {
    let mut timer = sleep(Duration::from_secs(60));
    tokio::select! {
      biased;
      _ = &mut timer => panic!("long timer expired"),
      _ = std::future::ready(()) => {}
    }
    timer.reset(Instant::now());
    assert!(
      Pin::new(&mut timer)
        .poll(&mut Context::from_waker(Waker::noop()))
        .is_ready()
    );

    let deadline = Instant::now() + Duration::from_millis(5);
    timer.reset(deadline);
    let mut tasks = Vec::new();
    for _ in 0..32 {
      tasks.push(tokio::spawn(sleep_until(deadline)));
    }
    timer.await;
    assert!(Instant::now() >= deadline);
    for task in tasks {
      task.await.expect("shared deadline");
    }
  });
}
