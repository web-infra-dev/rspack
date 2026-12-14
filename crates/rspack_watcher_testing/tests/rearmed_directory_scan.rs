#![cfg(target_os = "linux")]

use std::{
  fs,
  time::{Duration, SystemTime, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{EventAggregateHandler, EventHandler, FsWatcher, FsWatcherOptions};
use tokio::sync::mpsc;

struct Report(mpsc::UnboundedSender<FxHashSet<String>>);
impl EventAggregateHandler for Report {
  fn on_event_handle(&self, changed: FxHashSet<String>, _: FxHashSet<String>) {
    let _ = self.0.send(changed);
  }
}
impl EventHandler for Report {}

async fn watch(
  watcher: &FsWatcher,
  file: Option<InternedPath>,
  directory: Option<InternedPath>,
  missing: (Vec<InternedPath>, Vec<InternedPath>),
  start_time: SystemTime,
) -> mpsc::UnboundedReceiver<FxHashSet<String>> {
  let (tx, rx) = mpsc::unbounded_channel();
  watcher
    .watch(
      (file.into_iter(), std::iter::empty()),
      (directory.into_iter(), std::iter::empty()),
      (missing.0.into_iter(), missing.1.into_iter()),
      start_time,
      Box::new(Report(tx.clone())),
      Box::new(Report(tx)),
    )
    .await;
  rx
}

async fn until_reported(
  rx: &mut mpsc::UnboundedReceiver<FxHashSet<String>>,
  expected: &InternedPath,
) -> FxHashSet<String> {
  tokio::time::timeout(Duration::from_secs(5), async {
    let mut changes = FxHashSet::default();
    while !changes.contains(expected.as_str()) {
      changes.extend(rx.recv().await.expect("watch cycle should be active"));
    }
    changes
  })
  .await
  .expect("expected change was not reported")
}

async fn rearm_after_withdrawing_missing(add_context: bool) {
  let temp = tempfile::tempdir().expect("create fixture");
  let root = temp
    .path()
    .canonicalize()
    .expect("resolve fixture")
    .assert_utf8();
  let project = root.join("project");
  let src = InternedPath::from(project.join("src"));
  let missing = InternedPath::from(project.join("absent/deep/x.js"));
  let control = root.join("control");
  let marker = InternedPath::from(control.join("marker"));
  fs::create_dir_all(&src).expect("create src");
  fs::create_dir(&control).expect("create control");
  fs::File::create(&marker)
    .expect("create marker")
    .set_modified(UNIX_EPOCH)
    .expect("age marker");
  fs::File::open(&src)
    .expect("open src")
    .set_modified(UNIX_EPOCH)
    .expect("age src");
  let staged = root.join("staged");
  fs::write(&staged, "first").expect("stage file outside watched tree");
  // Give the new context a known mtime before either watch is installed:
  // only its initial scan can report it in the second cycle.
  let fresh_time = SystemTime::now();
  let fresh = add_context.then(|| {
    let dir = InternedPath::from(project.join("fresh"));
    fs::create_dir(&dir).expect("create new context");
    fs::File::open(&dir)
      .expect("open new context")
      .set_modified(fresh_time)
      .expect("date new context");
    dir
  });
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(10),
      ..Default::default()
    },
    Default::default(),
  );
  let mut first = watch(
    &watcher,
    Some(marker.clone()),
    Some(src.clone()),
    (vec![missing.clone()], vec![]),
    fresh_time - Duration::from_secs(2),
  )
  .await;
  fs::rename(&staged, src.join("added.js")).expect("edit src");
  until_reported(&mut first, &src).await;
  watcher.pause().expect("pause before next watch cycle");
  watcher.take_aggregated();

  let mut second = watch(
    &watcher,
    None,
    fresh.clone(),
    (vec![], vec![missing]),
    fresh
      .as_ref()
      .map_or_else(SystemTime::now, |_| fresh_time - Duration::from_secs(1)),
  )
  .await;
  // The marker fences all scan notifications queued before watch() returned.
  fs::write(&marker, "next cycle").expect("signal new cycle");
  let changes = until_reported(&mut second, &marker).await;
  assert!(
    !changes.contains(src.as_str()),
    "replayed a change already reported by the first cycle: {changes:?}"
  );
  if let Some(fresh) = fresh {
    assert!(
      changes.contains(fresh.as_str()),
      "new subscription missed its initial notification: {changes:?}"
    );
  }
  fs::write(src.join("later.js"), "second").expect("edit src after rearm");
  until_reported(&mut second, &src).await;
  watcher.close().await.expect("close watcher");
}

#[tokio::test]
async fn withdrawing_only_a_missing_dependency_does_not_replay_a_context_edit() {
  rearm_after_withdrawing_missing(false).await;
}

#[tokio::test]
async fn new_context_gets_initial_scan_while_retained_context_gets_a_recheck() {
  rearm_after_withdrawing_missing(true).await;
}
