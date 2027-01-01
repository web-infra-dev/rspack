#![cfg(unix)]

use std::{
  fs, iter,
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, FsWatcherOptions, TimeInfoEntry,
};
use tokio::sync::mpsc;

struct Changes(mpsc::UnboundedSender<String>);

impl EventHandler for Changes {
  fn on_change(&self, path: String) -> rspack_error::Result<()> {
    self.0.send(path).expect("record change");
    Ok(())
  }
}
struct Aggregates;
impl EventAggregateHandler for Aggregates {
  fn on_event_handle(&self, _: FxHashSet<String>, _: FxHashSet<String>) {}
  fn on_error(&self, error: rspack_error::Error) {
    panic!("watch failed: {error}")
  }
}

async fn receive(rx: &mut mpsc::UnboundedReceiver<String>, path: &str) {
  tokio::time::timeout(Duration::from_secs(8), async {
    while rx.recv().await.expect("watcher still active") != path {}
  })
  .await
  .unwrap_or_else(|_| panic!("no change for {path}"));
}

#[tokio::test]
async fn native_swap_keeps_watching_the_new_tree() {
  let temp = tempfile::tempdir().expect("tempdir");
  let base = temp
    .path()
    .canonicalize()
    .expect("canonicalize")
    .assert_utf8();
  let root = base.join("src");
  let top = root.join("config");
  let kept = top.join("env/nested/kept");
  let gone = top.join("env/nested/gone");
  let stage = base.join("stage");
  let old = kept.join("old.js");
  let new = kept.join("new.js");
  fs::create_dir_all(&kept).expect("kept");
  fs::create_dir_all(&gone).expect("gone");
  fs::write(&old, "old").expect("old file");
  fs::create_dir_all(stage.join("env/nested/kept")).expect("replacement");
  fs::write(stage.join("env/nested/kept/new.js"), "new").expect("new file");
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(60000),
      ..Default::default()
    },
    FsWatcherIgnored::None,
  );
  let (tx, mut rx) = mpsc::unbounded_channel();
  watcher
    .watch(
      (iter::empty(), iter::empty()),
      (
        [&root, &kept, &gone]
          .into_iter()
          .map(|p| InternedPath::from(p.as_path())),
        iter::empty(),
      ),
      (iter::empty(), iter::empty()),
      SystemTime::now(),
      Box::new(Aggregates),
      Box::new(Changes(tx)),
    )
    .await;
  assert!(
    watcher
      .collect_time_info_entries()
      .0
      .iter()
      .any(|(p, _)| p == old.as_str())
  );
  watcher.take_aggregated();
  fs::rename(&top, base.join("moved")).expect("move old directory out of the watched root");
  fs::rename(&stage, &top).expect("install new tree");
  receive(&mut rx, new.as_str()).await;
  tokio::time::timeout(Duration::from_secs(5), async {
    loop {
      let (changed, deleted) = watcher.peek_aggregated();
      if changed.contains(root.as_str())
        && changed.contains(kept.as_str())
        && deleted.contains(gone.as_str())
      {
        break;
      }
      tokio::time::sleep(Duration::from_millis(10)).await;
    }
  })
  .await
  .expect("both live directories changed and sibling removed");
  let (files, _) = watcher.collect_time_info_entries();
  assert!(
    !files
      .iter()
      .any(|(p, e)| p == old.as_str() && matches!(e, TimeInfoEntry::Entry { .. }))
  );
  watcher.take_aggregated();
  let later = kept.join("later.js");
  fs::write(&later, "still watched").expect("write to replacement");
  receive(&mut rx, later.as_str()).await;
  let (changed, deleted) = watcher.peek_aggregated();
  assert!(
    changed.contains(root.as_str()) && changed.contains(kept.as_str()),
    "{changed:?}"
  );
  assert!(!deleted.contains(kept.as_str()));
  watcher.close().await.expect("close");
}
