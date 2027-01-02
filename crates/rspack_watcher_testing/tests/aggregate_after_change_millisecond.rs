use std::{
  fs::File,
  iter::{empty, once},
  sync::mpsc::{self, Sender},
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath};
use rspack_util::{fx_hash::FxHashSet, time::current_time};
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsEventKind, FsWatcher, FsWatcherOptions, TimeInfoEntry,
};

struct Handler(Sender<u64>);

impl EventHandler for Handler {}

impl EventAggregateHandler for Handler {
  fn on_event_handle(&self, _: FxHashSet<String>, _: FxHashSet<String>) {
    let _ = self.0.send(current_time());
  }
}

/// A build started by the aggregate takes that moment as its start time, and a
/// file whose safe time is not before it counts as changed since.
#[test]
fn should_deliver_an_aggregate_after_the_millisecond_of_its_change() {
  let runtime = tokio::runtime::Builder::new_current_thread()
    .enable_all()
    .build()
    .expect("create caller runtime");
  let temp = tempfile::tempdir().expect("create fixture");
  let file = temp
    .path()
    .canonicalize()
    .expect("resolve fixture")
    .assert_utf8()
    .join("index.js");
  // An event for a file whose mtime is old and unchanged is ignored.
  File::create(&file)
    .and_then(|file| file.set_modified(SystemTime::now() + Duration::from_secs(3600)))
    .expect("create fixture");
  let path = InternedPath::from(file.as_path());
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(0),
      ..Default::default()
    },
    Default::default(),
  );
  let (tx, rx) = mpsc::channel();
  runtime.block_on(watcher.watch(
    (empty(), empty()),
    (empty(), empty()),
    (once(path.clone()), empty()),
    SystemTime::now(),
    Box::new(Handler(tx.clone())),
    Box::new(Handler(tx)),
  ));

  // Injected events skip the OS latency, so enough of them fit in the test to
  // reach every offset within a millisecond.
  for edit in 0..1000 {
    watcher.trigger_event(&path, FsEventKind::Change);
    let mut delivered = rx
      .recv_timeout(Duration::from_secs(10))
      .expect("the change should be aggregated");
    loop {
      let (files, _) = watcher.collect_time_info_entries();
      let safe_time = files.iter().find_map(|(path, entry)| match entry {
        TimeInfoEntry::Entry { safe_time, .. } if path == file.as_str() => Some(*safe_time),
        _ => None,
      });
      if safe_time.is_some_and(|safe_time| safe_time < delivered) {
        break;
      }
      // A late file system event for the fixture is aggregated too. The safe
      // time may belong to an aggregate that is still to come.
      delivered = rx.recv_timeout(Duration::from_secs(1)).unwrap_or_else(|_| {
        panic!("edit {edit}: changed at {safe_time:?}, delivered at {delivered}")
      });
    }
  }

  runtime.block_on(watcher.close()).expect("close watcher");
}
