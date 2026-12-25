use std::{
  fs,
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, Utf8Path as Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{EventAggregateHandler, EventHandler, FsWatcher, FsWatcherOptions};
use tempfile::TempDir;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

struct Aggregate(UnboundedSender<(FxHashSet<String>, FxHashSet<String>)>);

impl EventAggregateHandler for Aggregate {
  fn on_event_handle(&self, changed: FxHashSet<String>, removed: FxHashSet<String>) {
    let _ = self.0.send((changed, removed));
  }
}

struct Raw(UnboundedSender<String>);
impl EventHandler for Raw {
  fn on_delete(&self, path: String) -> rspack_error::Result<()> {
    let _ = self.0.send(path);
    Ok(())
  }
}

fn write_old(path: &Path, content: &str) {
  fs::write(path, content).expect("write fixture");
  fs::File::options()
    .write(true)
    .open(path)
    .expect("open fixture")
    .set_modified(SystemTime::now() - Duration::from_secs(60))
    .expect("set old mtime");
}

async fn assert_rename_result(operation: &str) {
  let temp = TempDir::new().expect("create fixture");
  let base = temp
    .path()
    .canonicalize()
    .expect("resolve fixture")
    .assert_utf8();
  let file = base.join("index.js");
  let backup = base.join("backup.js");
  let replacement = base.join("replacement.js");
  write_old(&file, "old");
  fs::write(&replacement, "new").expect("write replacement");
  let mtime = fs::metadata(&file)
    .expect("stat file")
    .modified()
    .expect("read mtime");
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(500),
      ..Default::default()
    },
    Default::default(),
  );
  let (tx, mut rx) = unbounded_channel();
  let (raw_tx, mut raw_rx) = unbounded_channel();
  watcher
    .watch(
      (
        vec![file.clone()].into_iter().map(Into::into),
        std::iter::empty(),
      ),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      SystemTime::now(),
      Box::new(Aggregate(tx)),
      Box::new(Raw(raw_tx)),
    )
    .await;
  fs::rename(&file, &backup).expect("rename source away");
  let removal = tokio::time::timeout(Duration::from_secs(5), raw_rx.recv()).await;
  if removal.is_err() {
    watcher.close().await.expect("close watcher");
  }
  assert_eq!(
    removal.expect("watcher should observe the rename source removal"),
    Some(file.as_str().to_owned())
  );
  let expect_removal = operation == "remove";
  if !expect_removal {
    // A batch queued before the file returns cannot describe its replacement.
    while rx.try_recv().is_ok() {}
  }
  match operation {
    "replace" => fs::rename(&replacement, &file).expect("install replacement"),
    "round-trip" => {
      fs::rename(&backup, &file).expect("restore source");
      assert_eq!(
        fs::metadata(&file)
          .expect("stat restored file")
          .modified()
          .expect("read restored mtime"),
        mtime
      );
    }
    "remove" => {}
    _ => unreachable!(),
  }

  // The removal and the file's return can land in separate aggregation windows.
  let batch = tokio::time::timeout(Duration::from_secs(5), async {
    while let Some((changed, removed)) = rx.recv().await {
      let expected = if expect_removal { &removed } else { &changed };
      if expected.contains(file.as_str()) {
        return Some((changed, removed));
      }
    }
    None
  })
  .await;
  watcher.close().await.expect("close watcher");
  let (changed, removed) = batch
    .unwrap_or_else(|_| panic!("timed out waiting for {operation} to be reported for {file}"))
    .expect("aggregate handler should remain active");
  assert!(
    changed.is_disjoint(&removed),
    "paths reported as both changed and removed: {changed:?}, {removed:?}"
  );
}

#[tokio::test]
async fn test_file_rename_reports_source_as_removed() {
  assert_rename_result("remove").await;
}

#[tokio::test]
async fn test_editor_replacement_eventually_reports_change() {
  assert_rename_result("replace").await;
}

#[tokio::test]
async fn test_rename_round_trip_with_unchanged_mtime_eventually_reports_change() {
  assert_rename_result("round-trip").await;
}
