#![cfg(target_os = "linux")]

use std::{
  fs,
  iter::{empty, once},
  os::unix::fs::symlink,
  time::{Duration, SystemTime, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{EventAggregateHandler, EventHandler, FsWatcher, FsWatcherOptions};
use tokio::{sync::mpsc, time::timeout};

type Batch = (FxHashSet<String>, FxHashSet<String>);
struct Events(mpsc::UnboundedSender<Batch>);

impl EventHandler for Events {}

impl EventAggregateHandler for Events {
  fn on_event_handle(&self, changed: FxHashSet<String>, removed: FxHashSet<String>) {
    self.0.send((changed, removed)).expect("send batch");
  }
}

fn write_old(path: &Utf8Path) {
  fs::create_dir_all(path.parent().expect("file parent")).expect("create target tree");
  fs::write(path, path.as_str()).expect("write target");
  fs::File::open(path)
    .expect("open target")
    .set_modified(UNIX_EPOCH + Duration::from_secs(12345))
    .expect("age target");
}

enum Restore {
  Steps,
  Empty,
  Move,
}

enum Kind {
  File,
  Directory,
  Missing,
}

#[tokio::test]
async fn file_link() {
  check(Kind::File).await;
}

#[tokio::test]
async fn directory_link() {
  check(Kind::Directory).await;
}

#[tokio::test]
async fn missing_under_link() {
  check(Kind::Missing).await;
}

async fn check(kind: Kind) {
  for restore in [Restore::Steps, Restore::Empty, Restore::Move] {
    check_recovery(&kind, restore).await;
  }
}

async fn check_recovery(kind: &Kind, restore: Restore) {
  let app = tempfile::tempdir().expect("app");
  let external = tempfile::tempdir().expect("external");
  let root = external.path().assert_utf8();
  let ext = root.join("ext");
  let pkg = ext.join("sub/pkg");
  let file = pkg.join("file.js");
  let link = app.path().assert_utf8().join("link");
  let other = link.with_file_name("other.js");
  fs::write(&other, "before").expect("create sibling");
  let dir = matches!(kind, Kind::Directory);
  let missing = matches!(kind, Kind::Missing);

  write_old(&file);
  symlink(if dir || missing { &pkg } else { &file }, &link).expect("link target");
  let logical = if missing { link.join("file.js") } else { link };
  let path = InternedPath::from(&logical);
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      aggregate_timeout: Some(40),
      ..Default::default()
    },
    Default::default(),
  );
  let (tx, mut rx) = mpsc::unbounded_channel();
  watcher
    .watch(
      (
        once(InternedPath::from(&other)).chain((!dir && !missing).then_some(path.clone())),
        empty(),
      ),
      (dir.then_some(path.clone()).into_iter(), empty()),
      (missing.then_some(path).into_iter(), empty()),
      SystemTime::now() + Duration::from_secs(60),
      Box::new(Events(tx.clone())),
      Box::new(Events(tx)),
    )
    .await;

  let wait = Duration::from_secs(5);
  let quiet = Duration::from_millis(200);
  let changed = |path: &Utf8Path| {
    Some((
      FxHashSet::from_iter([path.to_string()]),
      FxHashSet::default(),
    ))
  };
  let expected = changed(&logical);
  let sub = ext.join("sub");

  let ancestor = match restore {
    Restore::Empty => &sub,
    Restore::Steps | Restore::Move => &ext,
  };
  fs::remove_dir_all(ancestor).expect("remove ancestor");
  let (changes, removed) = timeout(wait, rx.recv())
    .await
    .expect("remove")
    .expect("watcher closed");
  assert!(changes.contains(logical.as_str()) || removed.contains(logical.as_str()));
  if matches!(restore, Restore::Move) {
    let stage = root.join("stage");
    write_old(&stage.join("sub/pkg/file.js"));
    fs::rename(stage, &ext).expect("move tree");
  } else {
    if matches!(restore, Restore::Steps) {
      for path in [&ext, &sub] {
        fs::create_dir(path).expect("create ancestor");
        assert!(timeout(quiet, rx.recv()).await.is_err(), "{path}");
      }
    }
    fs::create_dir_all(&pkg).expect("recreate package");
    if dir {
      assert_eq!(timeout(wait, rx.recv()).await.expect("mkdir"), expected);
    } else {
      assert!(timeout(quiet, rx.recv()).await.is_err());
    }
    fs::write(&file, "created").expect("create target");
  }
  assert_eq!(timeout(wait, rx.recv()).await.expect("restore"), expected);
  fs::write(&file, "edited").expect("edit target");
  assert_eq!(timeout(wait, rx.recv()).await.expect("edit"), expected);
  fs::write(&other, "after").expect("edit sibling");
  assert_eq!(
    timeout(wait, rx.recv()).await.expect("other"),
    changed(&other)
  );
  watcher.close().await.expect("close watcher");
}
