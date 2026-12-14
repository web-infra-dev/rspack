#![cfg(target_os = "linux")]

use std::{
  fs,
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{EventAggregateHandler, EventHandler, FsWatcher};
use tokio::sync::mpsc;

#[derive(Clone)]
struct Changes(mpsc::UnboundedSender<FxHashSet<String>>);

impl EventHandler for Changes {}

impl EventAggregateHandler for Changes {
  fn on_event_handle(&self, changed: FxHashSet<String>, _: FxHashSet<String>) {
    self.0.send(changed).expect("send changes");
  }
}

#[tokio::test]
async fn readding_a_missing_dependency_restores_recursive_coverage() {
  let tmp = tempfile::tempdir().unwrap();
  let root = tmp.path().canonicalize().unwrap().assert_utf8();
  let entry = root.join("index.js");
  let generated = root.join("generated");
  let missing = generated.join("optional.js");
  fs::File::create(&entry)
    .unwrap()
    .set_modified(SystemTime::now() - Duration::from_secs(60))
    .unwrap();

  let watcher = FsWatcher::new(Default::default(), Default::default());
  let (tx, mut rx) = mpsc::unbounded_channel();
  let changes = Changes(tx);
  // The entry keeps the root watched while the missing dependency toggles recursion.
  for round in 1..=3 {
    let entry_added = (round == 1).then(|| InternedPath::from(entry.as_path()));
    let missing_added = (round != 2).then(|| InternedPath::from(missing.as_path()));
    let missing_removed = (round == 2).then(|| InternedPath::from(missing.as_path()));
    watcher
      .watch(
        (entry_added.into_iter(), std::iter::empty()),
        (std::iter::empty(), std::iter::empty()),
        (missing_added.into_iter(), missing_removed.into_iter()),
        SystemTime::now(),
        Box::new(changes.clone()),
        Box::new(changes.clone()),
      )
      .await;
  }

  fs::create_dir(&generated).unwrap();
  // Drain the directory creation before writing the file so a recovery scan cannot find it.
  for path in [&entry, &missing] {
    fs::write(path, "updated").unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
      loop {
        let batch = rx.recv().await.expect("watcher closed");
        if batch.contains(path.as_str()) {
          break;
        }
      }
    })
    .await
    .unwrap_or_else(|_| panic!("missing notification for {path}"));
  }
  watcher.close().await.unwrap();
}
