use std::{
  fs,
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8PathBuf};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsEventKind, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
  TimeInfoEntry, testing::mock_watcher,
};
use tokio::sync::mpsc;

pub struct Batch {
  pub changed: FxHashSet<String>,
  pub removed: FxHashSet<String>,
}

struct Sender(mpsc::UnboundedSender<Batch>);
impl EventHandler for Sender {}

impl EventAggregateHandler for Sender {
  fn on_event_handle(&self, changed: FxHashSet<String>, removed: FxHashSet<String>) {
    self.0.send(Batch { changed, removed }).expect("send batch");
  }
}

pub struct Fixture {
  pub watcher: FsWatcher,
  root: Utf8PathBuf,
  _temp: tempfile::TempDir,
  tx: mpsc::UnboundedSender<Batch>,
  rx: mpsc::UnboundedReceiver<Batch>,
}

impl Fixture {
  pub fn new() -> Self {
    Self::with_options(false, FsWatcherIgnored::None)
  }

  pub fn with_options(follow_symlinks: bool, ignored: FsWatcherIgnored) -> Self {
    let temp = tempfile::tempdir().expect("temporary project");
    let root = temp
      .path()
      .canonicalize()
      .expect("resolve project")
      .assert_utf8();
    let (tx, rx) = mpsc::unbounded_channel();
    let watcher = mock_watcher(
      FsWatcherOptions {
        follow_symlinks,
        aggregate_timeout: Some(10),
        ..Default::default()
      },
      ignored,
    );
    Self {
      watcher,
      root,
      _temp: temp,
      tx,
      rx,
    }
  }

  pub fn path(&self, name: &str) -> Utf8PathBuf {
    self.root.join(name)
  }

  pub fn file(&self, name: &str) {
    let path = self.path(name);
    fs::create_dir_all(path.parent().expect("parent")).expect("create parent");
    fs::write(path, "fixture").expect("write fixture");
  }

  pub fn set_modified(&self, name: &str, time: SystemTime) {
    let mut options = fs::File::options();
    #[cfg(windows)]
    {
      use std::os::windows::fs::OpenOptionsExt;
      const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
      options.write(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
    }
    #[cfg(not(windows))]
    options.read(true);
    options
      .open(self.path(name))
      .expect("open fixture")
      .set_modified(time)
      .expect("set mtime");
  }

  pub fn intern(&self, name: &str) -> InternedPath {
    InternedPath::from(self.path(name))
  }

  pub async fn watch(&self, files: &[&str], dirs: &[&str], missing: &[&str]) {
    // These cases only want notifications for events injected after the initial scan.
    self
      .watch_since(
        files,
        dirs,
        missing,
        SystemTime::now() + Duration::from_secs(120),
      )
      .await;
  }

  pub async fn watch_since(
    &self,
    files: &[&str],
    dirs: &[&str],
    missing: &[&str],
    start: SystemTime,
  ) {
    let add = |items: &[&str]| {
      items
        .iter()
        .map(|item| self.intern(item))
        .collect::<Vec<_>>()
        .into_iter()
    };
    self
      .watcher
      .watch(
        (add(files), std::iter::empty()),
        (add(dirs), std::iter::empty()),
        (add(missing), std::iter::empty()),
        start,
        Box::new(Sender(self.tx.clone())),
        Box::new(Sender(self.tx.clone())),
      )
      .await;
  }

  pub fn inject(&self, name: &str, kind: FsEventKind) {
    self.watcher.trigger_event(&self.intern(name), kind);
  }

  pub async fn batch(&mut self) -> Batch {
    tokio::time::timeout(Duration::from_secs(5), self.rx.recv())
      .await
      .expect("timed out waiting for aggregate")
      .expect("event stream closed")
  }

  pub async fn changed(&mut self, name: &str) {
    let batch = self.batch().await;
    assert!(
      batch.changed.contains(self.path(name).as_str()),
      "{name} missing from {:?}",
      batch.changed
    );
  }

  pub fn mkdir(&self, name: &str) {
    fs::create_dir_all(self.path(name)).expect("create directory");
  }

  #[cfg(unix)]
  pub fn symlink(&self, target: &str, name: &str) {
    std::os::unix::fs::symlink(self.path(target), self.path(name)).expect("create link");
  }

  pub async fn unwatch_dir(&self, name: &str) {
    let empty = std::iter::empty;
    self
      .watcher
      .watch(
        (empty(), empty()),
        (empty(), std::iter::once(self.intern(name))),
        (empty(), empty()),
        SystemTime::now(),
        Box::new(Sender(self.tx.clone())),
        Box::new(Sender(self.tx.clone())),
      )
      .await;
  }

  // The missing marker follows earlier events through the same FIFO. Any prior
  // notification must appear in this batch or a preceding one.
  pub async fn expect_only_marker(&mut self) {
    self.inject("marker", FsEventKind::Remove);
    let batch = self.batch().await;
    assert!(
      batch.changed.is_empty(),
      "unexpected changes: {:?}",
      batch.changed
    );
    assert_eq!(batch.removed.len(), 1);
    assert!(batch.removed.contains(self.path("marker").as_str()));
  }

  pub fn file_time(&self, name: &str) -> Option<TimeInfoEntry> {
    let path = self.path(name);
    self
      .watcher
      .collect_time_info_entries()
      .0
      .into_iter()
      .find_map(|(key, value)| (path.as_str() == key).then_some(value))
  }

  pub fn directory_time(&self, name: &str) -> Option<TimeInfoEntry> {
    let path = self.path(name);
    self
      .watcher
      .collect_time_info_entries()
      .1
      .into_iter()
      .find_map(|(key, value)| (path.as_str() == key).then_some(value))
  }

  pub fn file_safe_time(&self, name: &str) -> u64 {
    match self.file_time(name) {
      Some(TimeInfoEntry::Entry { safe_time, .. }) => safe_time,
      entry => panic!("expected file timestamp for {name}, got {entry:?}"),
    }
  }
}
