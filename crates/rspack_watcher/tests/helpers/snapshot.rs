use std::time::Duration;

use rspack_paths::Utf8Path;
use rspack_watcher::{FsWatcher, TimeInfoEntries, TimeInfoEntry};
use tokio::time::{Instant, sleep};

pub fn entry<'a>(entries: &'a TimeInfoEntries, path: &Utf8Path) -> Option<&'a TimeInfoEntry> {
  entries
    .iter()
    .find(|(name, _)| name == path.as_str())
    .map(|(_, entry)| entry)
}

pub fn has_file(files: &TimeInfoEntries, path: &Utf8Path) -> bool {
  files
    .iter()
    .any(|(name, info)| name == path.as_str() && matches!(info, TimeInfoEntry::Entry { .. }))
}

pub async fn wait_for_snapshot(
  watcher: &FsWatcher,
  ready: impl Fn(&TimeInfoEntries, &TimeInfoEntries) -> bool,
) -> (TimeInfoEntries, TimeInfoEntries) {
  let deadline = Instant::now() + Duration::from_secs(10);
  loop {
    let (files, dirs) = watcher.collect_time_info_entries();
    if ready(&files, &dirs) {
      return (files, dirs);
    }
    assert!(
      Instant::now() < deadline,
      "timed out waiting for snapshot, last files: {files:?}, directories: {dirs:?}, pending changes: {:?}",
      watcher.peek_aggregated()
    );
    sleep(Duration::from_millis(10)).await;
  }
}
