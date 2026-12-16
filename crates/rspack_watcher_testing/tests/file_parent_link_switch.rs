#![cfg(unix)]

use std::{
  fs,
  iter::empty,
  os::unix::fs::symlink,
  time::{Duration, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path, Utf8PathBuf};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{EventAggregateHandler, EventHandler, FsWatcher, FsWatcherOptions};
use tokio::{sync::mpsc, time::timeout};

type Batch = (FxHashSet<String>, FxHashSet<String>);
struct Events(mpsc::UnboundedSender<Batch>);

impl EventHandler for Events {}

impl EventAggregateHandler for Events {
  fn on_event_handle(&self, changed: FxHashSet<String>, removed: FxHashSet<String>) {
    self.0.send((changed, removed)).expect("record batch");
  }
}

struct Fixture {
  _temp: tempfile::TempDir,
  root: Utf8PathBuf,
  watcher: FsWatcher,
  rx: mpsc::UnboundedReceiver<Batch>,
}

impl Fixture {
  async fn new(files: &[&str]) -> Self {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().canonicalize().expect("root").assert_utf8();
    for dir in ["A/dist", "B/dist"] {
      fs::create_dir_all(root.join(dir)).expect("mkdir");
      fs::write(root.join(dir).join("generated.js"), dir).expect("write");
    }
    symlink("A", root.join("current")).expect("current");
    symlink("A", root.join("stable")).expect("stable");
    let watcher = FsWatcher::new(
      FsWatcherOptions {
        follow_symlinks: true,
        ..Default::default()
      },
      Default::default(),
    );
    let (tx, rx) = mpsc::unbounded_channel();
    let added = files.iter().map(|dir| InternedPath::from(file(&root, dir)));
    watcher
      .watch(
        (added, empty()),
        (empty(), empty()),
        (empty(), empty()),
        UNIX_EPOCH,
        Box::new(Events(tx.clone())),
        Box::new(Events(tx)),
      )
      .await;
    let mut fixture = Self {
      _temp: temp,
      root,
      watcher,
      rx,
    };
    fixture.expect(files, &[], "initial scan").await;
    fixture
  }

  fn switch(&self, link: &str, target: &str) {
    let next = self.root.join("next");
    symlink(target, &next).expect("stage");
    fs::rename(next, self.root.join(link)).expect("replace");
  }

  async fn expect(&mut self, changed: &[&str], removed: &[&str], step: &str) {
    let paths = |dirs: &[&str]| {
      dirs
        .iter()
        .map(|dir| file(&self.root, dir).to_string())
        .collect()
    };
    let batch = timeout(Duration::from_secs(5), self.rx.recv())
      .await
      .expect(step);
    assert_eq!(batch, Some((paths(changed), paths(removed))), "{step}");
  }

  async fn quiet(&mut self) {
    let stale = timeout(Duration::from_millis(300), self.rx.recv()).await;
    assert!(stale.is_err(), "unexpected notification: {stale:?}");
  }
}

fn file(root: &Utf8Path, dir: &str) -> Utf8PathBuf {
  root.join(dir).join("dist/generated.js")
}

#[tokio::test]
async fn switch_back_before_output_directory_is_recreated() {
  let mut f = Fixture::new(&["current"]).await;
  let dist = f.root.join("A/dist");
  fs::rename(&dist, f.root.join("old-dist")).expect("move dist");
  f.expect(&[], &["current"], "removed dist").await;
  for dir in ["B", "A"] {
    f.switch("current", dir);
    f.expect(&["current"], &[], dir).await;
  }
  fs::create_dir(dist).expect("restore dist");
  for content in ["regenerated", "edited"] {
    fs::write(file(&f.root, "A"), content).expect("write A");
    f.expect(&["current"], &[], content).await;
  }
  fs::write(file(&f.root, "B"), "stale").expect("edit B");
  f.quiet().await;
  f.watcher.close().await.expect("close");
}

#[tokio::test]
async fn switch_back_through_an_alias_and_follow_its_next_change() {
  let mut f = Fixture::new(&["current"]).await;
  for dir in ["B", "stable"] {
    f.switch("current", dir);
    f.expect(&["current"], &[], dir).await;
  }
  fs::write(file(&f.root, "A"), "edit").expect("edit A");
  f.expect(&["current"], &[], "edit A").await;
  fs::write(file(&f.root, "B"), "stale").expect("edit B");
  f.quiet().await;
  f.switch("stable", "B");
  f.expect(&["current"], &[], "stable retargeted").await;
  fs::write(file(&f.root, "B"), "new").expect("edit B");
  f.expect(&["current"], &[], "edit B").await;
  f.watcher.close().await.expect("close");
}

#[tokio::test]
async fn add_and_remove_a_shared_hop_without_changing_the_file() {
  let mut f = Fixture::new(&["current", "stable"]).await;
  f.switch("current", "stable");
  f.expect(&["current"], &[], "add hop").await;
  f.switch("stable", "B");
  f.expect(&["current", "stable"], &[], "both follow stable")
    .await;
  f.switch("current", "B");
  f.expect(&["current"], &[], "drop hop").await;
  f.switch("stable", "A");
  f.expect(&["stable"], &[], "only stable follows A").await;
  fs::write(file(&f.root, "B"), "edit").expect("edit B");
  f.expect(&["current"], &[], "current stays on B").await;
  f.watcher.close().await.expect("close");
}
