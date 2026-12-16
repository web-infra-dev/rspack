use std::{sync::Arc, time::Duration};

use rspack_paths::InternedPath;
use rspack_watcher::{FsEventKind, FsWatcher, FsWatcherIgnored, FsWatcherOptions};
use tokio::sync::Notify;

// All fixture paths are absolute. This synthetic path never reaches the subscription
// router, so it cannot affect timestamps, subscriptions or aggregate batches.
const MARKER: &str = "test-scan-barrier";

pub struct ScanBarrier(Arc<Notify>);

impl ScanBarrier {
  pub fn watcher(options: FsWatcherOptions) -> (FsWatcher, Self) {
    let ready = Arc::new(Notify::new());
    let signal = Arc::clone(&ready);
    let ignored = FsWatcherIgnored::Function(Arc::new(move |path| {
      let marker = path == MARKER;
      if marker {
        signal.notify_one();
      }
      Box::pin(async move { marker })
    }));
    (FsWatcher::new(options, ignored), Self(ready))
  }

  // watch() awaits its own scan. If recovery already owned a directory, the
  // event processor finishes that scan before it can process this marker.
  pub async fn wait(&self, watcher: &FsWatcher) {
    watcher.trigger_event(&InternedPath::from(MARKER), FsEventKind::Change);
    tokio::time::timeout(Duration::from_secs(10), self.0.notified())
      .await
      .expect("event processor did not finish the scans queued before the marker");
  }
}
