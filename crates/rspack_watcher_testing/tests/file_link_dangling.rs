#![cfg(unix)]

use std::{
  fs,
  os::unix::fs::symlink,
  time::{Duration, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path, Utf8PathBuf as PathBuf};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
};
use tokio::{sync::mpsc, time::timeout};

type Batch = (FxHashSet<String>, FxHashSet<String>);
struct Recorder(mpsc::UnboundedSender<Batch>);

impl EventAggregateHandler for Recorder {
  fn on_event_handle(&self, changed: FxHashSet<String>, deleted: FxHashSet<String>) {
    self.0.send((changed, deleted)).expect("record batch");
  }
}

impl EventHandler for Recorder {}

struct Fixture {
  _tmp: tempfile::TempDir,
  entry: PathBuf,
  v1: PathBuf,
  v2: PathBuf,
}

impl Fixture {
  fn new() -> Self {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("root").assert_utf8();
    for dir in ["src", "pkg-v1", "pkg-v2"] {
      fs::create_dir(root.join(dir)).expect("mkdir");
    }
    let entry = root.join("src/entry.js");
    let v1 = root.join("pkg-v1/index.js");
    fs::write(&v1, "one").expect("v1");
    symlink(&v1, &entry).expect("entry");
    Self {
      _tmp: tmp,
      entry,
      v1,
      v2: root.join("pkg-v2/index.js"),
    }
  }

  fn retarget(&self, target: &Path) {
    let staged = self.entry.with_file_name(".next");
    symlink(target, &staged).expect("stage link");
    fs::rename(staged, &self.entry).expect("replace link");
  }
}

struct Watch {
  watcher: FsWatcher,
  tx: mpsc::UnboundedSender<Batch>,
  rx: mpsc::UnboundedReceiver<Batch>,
}

impl Watch {
  async fn start(files: &[&Path], ignored: FsWatcherIgnored) -> Self {
    let watcher = FsWatcher::new(
      FsWatcherOptions {
        follow_symlinks: true,
        ..Default::default()
      },
      ignored,
    );
    let (tx, rx) = mpsc::unbounded_channel();
    let watch = Self { watcher, tx, rx };
    watch.update(files, &[]).await;
    watch
  }

  async fn update(&self, added: &[&Path], removed: &[&Path]) {
    self
      .watcher
      .watch(
        (
          added.iter().copied().map(InternedPath::from),
          removed.iter().copied().map(InternedPath::from),
        ),
        (std::iter::empty(), std::iter::empty()),
        (std::iter::empty(), std::iter::empty()),
        UNIX_EPOCH,
        Box::new(Recorder(self.tx.clone())),
        Box::new(Recorder(self.tx.clone())),
      )
      .await;
  }

  async fn expect(&mut self, step: &str, changed: &[&Path], deleted: &[&Path]) {
    let paths = |paths: &[&Path]| paths.iter().map(|p| p.to_string()).collect();
    let batch = timeout(Duration::from_secs(5), self.rx.recv())
      .await
      .expect(step);
    assert_eq!(batch, Some((paths(changed), paths(deleted))), "{step}");
  }

  async fn expect_quiet(&mut self, step: &str) {
    let batch = timeout(Duration::from_millis(300), self.rx.recv()).await;
    assert!(batch.is_err(), "{step}: {batch:?}");
  }

  async fn finish(self, remaining: &[&Path]) {
    self.update(&[], remaining).await;
    assert_eq!(self.watcher.index_sizes(), (0, 0));
    self.watcher.close().await.expect("close");
  }
}

#[tokio::test]
async fn retarget_follows_creation_and_edits_in_an_unwatched_directory() {
  let f = Fixture::new();
  let files = [f.entry.as_path()];
  let mut watch = Watch::start(&files, FsWatcherIgnored::None).await;
  watch.expect("initial scan", &files, &[]).await;
  f.retarget(&f.v2);
  watch.expect("retarget", &files, &[]).await;
  fs::write(&f.v2, "two").expect("create v2");
  watch.expect("create v2", &files, &[]).await;
  fs::write(&f.v2, "edited").expect("edit v2");
  watch.expect("edit v2", &files, &[]).await;
  fs::remove_file(&f.v2).expect("delete v2");
  watch.expect("delete v2", &[], &files).await;
  watch.finish(&files).await;
}

#[tokio::test]
async fn retarget_stops_v1_notifications_and_can_be_unsubscribed_before_creation() {
  let f = Fixture::new();
  let files = [f.entry.as_path()];
  let mut watch = Watch::start(&files, FsWatcherIgnored::None).await;
  watch.expect("initial scan", &files, &[]).await;
  f.retarget(&f.v2);
  watch.expect("retarget", &files, &[]).await;
  fs::write(&f.v1, "old").expect("edit v1");
  watch.expect_quiet("edit v1").await;
  watch.update(&[], &files).await;
  assert_eq!(watch.watcher.index_sizes(), (0, 0));
  fs::write(&f.v2, "two").expect("create v2");
  watch.expect_quiet("creation after unsubscribe").await;
  watch.watcher.close().await.expect("close");
}

#[tokio::test]
async fn retarget_preserves_shared_alias_and_direct_subscriptions() {
  let f = Fixture::new();
  let alias = f.entry.with_file_name("alias.js");
  symlink(&f.v1, &alias).expect("alias");
  let mut watch = Watch::start(&[&f.entry, &alias, &f.v1, &f.v2], FsWatcherIgnored::None).await;
  watch
    .expect("initial scan", &[&f.entry, &alias, &f.v1], &[&f.v2])
    .await;
  f.retarget(&f.v2);
  watch.expect("retarget", &[&f.entry], &[]).await;
  fs::write(&f.v1, "old").expect("edit v1");
  watch.expect("edit v1", &[&alias, &f.v1], &[]).await;
  fs::write(&f.v2, "two").expect("create v2");
  watch.expect("create v2", &[&f.entry, &f.v2], &[]).await;
  watch.update(&[], &[&f.entry]).await;
  fs::write(&f.v2, "edited").expect("edit v2");
  watch.expect("after unsubscribe", &[&f.v2], &[]).await;
  watch.finish(&[&alias, &f.v1, &f.v2]).await;
}

#[tokio::test]
async fn ignored_dangling_target_detaches_the_old_file_but_keeps_the_link() {
  let f = Fixture::new();
  let files = [f.entry.as_path()];
  let mut watch = Watch::start(&files, FsWatcherIgnored::Path(f.v2.to_string())).await;
  watch.expect("initial scan", &files, &[]).await;
  f.retarget(&f.v2);
  watch.expect("retarget", &files, &[]).await;
  fs::write(&f.v1, "old").expect("edit v1");
  fs::write(&f.v2, "two").expect("create v2");
  watch.expect_quiet("old and ignored targets").await;
  f.retarget(&f.v1);
  watch.expect("retarget back", &files, &[]).await;
  fs::write(&f.v1, "edited").expect("edit v1");
  watch.expect("edit v1 again", &files, &[]).await;
  watch.finish(&files).await;
}
