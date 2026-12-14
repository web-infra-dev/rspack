#![cfg(target_os = "linux")]

use std::{
  fs,
  os::unix::fs::symlink,
  sync::Arc,
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsEventKind, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
};
use tokio::sync::{Notify, mpsc};

type Batch = Result<FxHashSet<String>, String>;
#[derive(Clone)]
struct Report(mpsc::UnboundedSender<Batch>);
impl EventHandler for Report {}
impl EventAggregateHandler for Report {
  fn on_event_handle(&self, changed: FxHashSet<String>, _: FxHashSet<String>) {
    let _ = self.0.send(Ok(changed));
  }
  fn on_error(&self, error: rspack_error::Error) {
    let _ = self.0.send(Err(error.to_string()));
  }
}

async fn watch(
  watcher: &FsWatcher,
  marker: Option<InternedPath>,
  added: Vec<InternedPath>,
  removed: Vec<InternedPath>,
) -> mpsc::UnboundedReceiver<Batch> {
  let (tx, rx) = mpsc::unbounded_channel();
  watcher
    .watch(
      (marker.into_iter(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (added.into_iter(), removed.into_iter()),
      SystemTime::now(),
      Box::new(Report(tx.clone())),
      Box::new(Report(tx)),
    )
    .await;
  rx
}

async fn expect_change(rx: &mut mpsc::UnboundedReceiver<Batch>, path: &InternedPath) {
  tokio::time::timeout(Duration::from_secs(5), async {
    loop {
      let changes = rx
        .recv()
        .await
        .expect("watch handler closed")
        .expect("watch cycle failed");
      if changes.contains(path.as_str()) {
        break;
      }
    }
  })
  .await
  .expect("change should reach this cycle's handler");
}

async fn replace_dangling_parent(deliver_link_event: bool) {
  let temp = tempfile::tempdir().expect("create fixture");
  let root = temp
    .path()
    .canonicalize()
    .expect("resolve fixture")
    .assert_utf8();
  let owner = root.join("outer/sub2");
  let target = root.join("target");
  fs::create_dir_all(&owner).expect("create link parent");
  fs::create_dir(&target).expect("create link target");
  let link = InternedPath::from(owner.join("link"));
  symlink(&target, &link).expect("create directory symlink");
  let entry = InternedPath::from(link.join("sub/entry.js"));
  let deep = InternedPath::from(root.join("outer/absent/deep/x.js"));
  let marker = InternedPath::from(root.join("marker"));
  let gate = InternedPath::from(root.join("pause-event-processor"));
  let entered = Arc::new(Notify::new());
  let release = Arc::new(Notify::new());
  let ignored = if deliver_link_event {
    FsWatcherIgnored::None
  } else {
    let gate = gate.clone();
    let entered = Arc::clone(&entered);
    let release = Arc::clone(&release);
    FsWatcherIgnored::Function(Arc::new(move |path| {
      if path != gate.as_str() {
        return Box::pin(async { false });
      }
      let release = Arc::clone(&release);
      entered.notify_one();
      Box::pin(async move {
        release.notified().await;
        true
      })
    }))
  };
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(10),
      ..Default::default()
    },
    ignored,
  );
  let mut first = watch(
    &watcher,
    Some(marker.clone()),
    vec![deep.clone(), entry.clone()],
    vec![],
  )
  .await;
  fs::write(&marker, "ready").expect("signal registration");
  expect_change(&mut first, &marker).await;

  if !deliver_link_event {
    watcher.trigger_event(&gate, FsEventKind::Change);
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
      .await
      .expect("pause native event delivery");
  }
  fs::remove_dir(&target).expect("make link dangling");
  if deliver_link_event {
    watcher.trigger_event(&link, FsEventKind::Change);
    fs::write(&marker, "link checked").expect("signal link event");
    expect_change(&mut first, &marker).await;
  }
  let next = tokio::time::timeout(
    Duration::from_secs(5),
    watch(&watcher, None, vec![], vec![deep]),
  )
  .await;
  release.notify_one();
  let mut second = next.expect("replan while native events are queued");
  fs::write(&marker, "next cycle").expect("signal next cycle");
  expect_change(&mut second, &marker).await;

  let replacement = root.join("replacement");
  fs::create_dir_all(replacement.join("sub")).expect("create replacement");
  fs::write(replacement.join("sub/entry.js"), "restored").expect("create entry");
  let staged = owner.join("new-link");
  symlink(&replacement, &staged).expect("prepare new symlink");
  fs::rename(&staged, &link).expect("retarget the link");
  expect_change(&mut second, &entry).await;
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn dangling_parent_releases_recursive_ancestor_and_follows_retarget() {
  replace_dangling_parent(true).await;
}

#[tokio::test]
async fn dangling_parent_can_replan_immediately_after_target_deletion() {
  replace_dangling_parent(false).await;
}
