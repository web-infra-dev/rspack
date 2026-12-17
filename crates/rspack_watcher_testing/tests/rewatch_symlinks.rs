#![cfg(target_os = "linux")]

use std::{
  fs,
  iter::empty,
  os::unix::fs::symlink,
  sync::Arc,
  time::{Duration, SystemTime, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
};
use tokio::{sync::mpsc, time::timeout};

type Batch = (FxHashSet<String>, FxHashSet<String>);
struct Events(mpsc::UnboundedSender<Batch>);

impl EventHandler for Events {}
impl EventAggregateHandler for Events {
  fn on_event_handle(&self, changed: FxHashSet<String>, removed: FxHashSet<String>) {
    self.0.send((changed, removed)).expect("send batch");
  }
}

enum Dependency {
  File,
  Directory,
  Missing,
  Direct,
}

#[tokio::test]
async fn file_switches_only_on_rewatch() {
  check(Dependency::File).await;
}

#[tokio::test]
async fn directory_under_a_retargeted_parent() {
  check(Dependency::Directory).await;
}

#[tokio::test]
async fn missing_under_a_retargeted_parent() {
  check(Dependency::Missing).await;
}

#[tokio::test]
async fn direct_file_replaced_during_compilation_before_event_delivery() {
  check(Dependency::Direct).await;
}

async fn check(kind: Dependency) {
  let tmp = tempfile::tempdir().expect("temporary directory");
  let root = tmp
    .path()
    .canonicalize()
    .expect("resolve root")
    .assert_utf8();
  let link = root.join("current");
  let a = root.join("A/pkg/index.js");
  let b = root.join("B/pkg/index.js");
  for path in [&a, &b] {
    fs::create_dir_all(path.parent().expect("parent")).expect("create directory");
  }
  if !matches!(kind, Dependency::Missing) {
    fs::write(&a, "initial").expect("write initial target");
  }
  let direct = matches!(kind, Dependency::Direct);
  if direct {
    fs::write(&link, "direct").expect("write direct file");
  } else {
    symlink("A", &link).expect("link parent");
  }
  let logical = match kind {
    Dependency::Directory => link.join("pkg"),
    Dependency::Direct => link.clone(),
    _ => link.join("pkg/index.js"),
  };
  let gate = Arc::new(tokio::sync::Mutex::new(()));
  let filter = Arc::clone(&gate);
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      aggregate_timeout: Some(40),
      ..Default::default()
    },
    FsWatcherIgnored::Function(Arc::new(move |_| {
      let gate = Arc::clone(&filter);
      Box::pin(async move {
        let _guard = gate.lock().await;
        false
      })
    })),
  );
  let (tx, mut rx) = mpsc::unbounded_channel();
  let watch = |initial, start| {
    let add = |enabled: bool| {
      (
        (initial && enabled)
          .then(|| InternedPath::from(&logical))
          .into_iter(),
        empty(),
      )
    };
    watcher.watch(
      add(matches!(kind, Dependency::File | Dependency::Direct)),
      add(matches!(kind, Dependency::Directory)),
      add(matches!(kind, Dependency::Missing)),
      start,
      Box::new(Events(tx.clone())),
      Box::new(Events(tx.clone())),
    )
  };
  let changed = Some((
    [logical.to_string()].into_iter().collect(),
    FxHashSet::default(),
  ));
  let wait = Duration::from_secs(5);
  let quiet = Duration::from_millis(200);
  watch(true, UNIX_EPOCH).await;
  assert_eq!(
    timeout(wait, rx.recv()).await.expect("initial scan"),
    changed
  );
  if direct {
    watcher.pause().expect("pause");
    let _block_events = gate.lock().await;
    symlink(&b, root.join("next")).expect("stage direct link");
    fs::rename(root.join("next"), &link).expect("replace direct file");
    timeout(wait, watch(false, SystemTime::now()))
      .await
      .expect("empty update before the event");
  } else {
    symlink("B", root.join("next")).expect("stage parent link");
    fs::rename(root.join("next"), &link).expect("replace parent link");
  }
  assert_eq!(
    timeout(wait, rx.recv()).await.expect("replacement"),
    changed
  );
  watcher.pause().expect("pause");
  let start = SystemTime::now();
  fs::write(&b, "during build").expect("write new target");
  tokio::time::sleep(quiet).await;
  assert_eq!(
    watcher.take_aggregated(),
    Batch::default(),
    "switched too early"
  );
  watch(false, start).await;
  assert_eq!(timeout(wait, rx.recv()).await.expect("catch up"), changed);
  watch(false, start).await;
  fs::write(&a, "stale").expect("edit old target");
  assert!(timeout(quiet, rx.recv()).await.is_err());
  fs::write(&b, "active").expect("edit new target");
  assert_eq!(timeout(wait, rx.recv()).await.expect("new target"), changed);
  watcher.close().await.expect("close");
}
