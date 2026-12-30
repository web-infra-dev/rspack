pub(crate) mod actor;
pub(crate) mod dir_attach;
pub(crate) mod dir_ingest;
pub(crate) mod dir_lifecycle;
pub(crate) mod dir_node;
pub(crate) mod dir_snapshot;
pub(crate) mod dispatch;
pub(crate) mod engine;
pub(crate) mod engine_effects;
pub(crate) mod injected;
mod live_stat;
pub(crate) mod messages;
pub(crate) mod rebind;
pub(crate) mod symlink_scope;
pub(crate) mod time_info;
pub(crate) mod types;
pub(crate) mod watch_batch;

#[allow(unused_imports)]
pub(crate) use dir_node::*;
#[allow(unused_imports)]
pub(crate) use engine::*;
#[allow(unused_imports)]
pub(crate) use messages::*;
#[allow(unused_imports)]
pub(crate) use types::*;

/// Spawns a fire-and-forget future through a single type-erased `tokio::spawn`
/// entry point so cold control tasks share one runtime task monomorphization.
pub(crate) fn spawn_detached(fut: impl std::future::Future<Output = ()> + Send + 'static) {
  #[inline(never)]
  fn spawn_boxed(fut: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>) {
    tokio::spawn(fut);
  }
  spawn_boxed(Box::pin(fut));
}

/// Runs a blocking closure through a single type-erased `spawn_blocking` entry
/// point so callers share one `BlockingTask` / scheduler monomorphization.
pub(crate) async fn run_blocking<R: Send + 'static>(
  f: impl FnOnce() -> R + Send + 'static,
) -> Option<R> {
  #[inline(never)]
  fn spawn_blocking_erased(job: Box<dyn FnOnce() + Send>) {
    tokio::task::spawn_blocking(job);
  }
  let (tx, rx) = tokio::sync::oneshot::channel();
  spawn_blocking_erased(Box::new(move || {
    let _ = tx.send(f());
  }));
  rx.await.ok()
}
