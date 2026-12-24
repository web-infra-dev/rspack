use std::{
  fs,
  iter::empty,
  os::unix::fs::symlink,
  sync::atomic::{AtomicUsize, Ordering},
  time::{Duration, SystemTime, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path, Utf8PathBuf};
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
    self.0.send((changed, removed)).expect("record batch");
  }
}

pub(super) struct Fixture {
  _temp: tempfile::TempDir,
  pub root: Utf8PathBuf,
}

impl Fixture {
  pub fn new(files: &[&str]) -> Self {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().canonicalize().expect("root").assert_utf8();
    for dir in ["A", "B"] {
      for name in files {
        let file = root.join(dir).join(name);
        fs::create_dir_all(file.parent().expect("parent")).expect("mkdir");
        fs::write(file, dir).expect("initial file");
      }
    }
    symlink("A", root.join("current")).expect("current");
    Self { _temp: temp, root }
  }

  pub fn with_file_link() -> Self {
    let f = Self::new(&["generated.js"]);
    f.switch("A/entry.js", "generated.js");
    f.write("B/entry.js", "initial");
    f
  }

  pub fn switch(&self, link: &str, target: &str) {
    let next = self.root.join("next");
    symlink(target, &next).expect("stage link");
    fs::rename(next, self.root.join(link)).expect("switch link");
  }

  pub fn write(&self, path: &str, content: &str) {
    fs::write(self.root.join(path), content).expect("write file");
  }

  fn paths(&self, files: &[&str]) -> FxHashSet<String> {
    files
      .iter()
      .map(|p| self.root.join(p).into_string())
      .collect()
  }

  pub async fn watch(&self, files: &[&str]) -> Watch<'_> {
    self.watch_with(files, FsWatcherIgnored::None).await
  }

  pub async fn watch_with(&self, files: &[&str], ignored: FsWatcherIgnored) -> Watch<'_> {
    let watcher = FsWatcher::new(
      FsWatcherOptions {
        follow_symlinks: true,
        ..Default::default()
      },
      ignored,
    );
    let (tx, rx) = mpsc::unbounded_channel();
    let mut watch = Watch {
      fixture: self,
      watcher,
      tx,
      rx,
    };
    // A fresh watcher can share the fixture with a live one.
    static NEXT_MARKER: AtomicUsize = AtomicUsize::new(0);
    let id = NEXT_MARKER.fetch_add(1, Ordering::Relaxed);
    let marker = InternedPath::from(self.root.join(format!("scan-done-{id}")));
    watch
      .subscribe(files, UNIX_EPOCH, Some(marker.clone()))
      .await;
    // An injected event can overtake setup writes still pending in FSEvents.
    // Create the marker on disk after the scan has queued every symlink hop.
    fs::File::create_new(marker.as_path()).expect("create scan marker");
    let mut seen = FxHashSet::default();
    loop {
      let (mut changed, removed) = watch.next("initial scan").await;
      let done = changed.remove(marker.as_str());
      // A fresh scan can report the link change or the absent target for a missing file.
      for path in &removed {
        assert!(!Path::new(path).try_exists().expect("check removed path"));
      }
      seen.extend(changed);
      seen.extend(removed);
      if done {
        break;
      }
    }
    assert_eq!(seen, self.paths(files));
    watch
  }
}

pub(super) struct Watch<'a> {
  fixture: &'a Fixture,
  pub watcher: FsWatcher,
  tx: mpsc::UnboundedSender<Batch>,
  rx: mpsc::UnboundedReceiver<Batch>,
}

impl Watch<'_> {
  pub async fn subscribe(&self, added: &[&str], start: SystemTime, missing: Option<InternedPath>) {
    let files = added
      .iter()
      .map(|p| InternedPath::from(self.fixture.root.join(p)));
    self
      .watcher
      .watch(
        (files, empty()),
        (empty(), empty()),
        (missing.into_iter(), empty()),
        start,
        Box::new(Events(self.tx.clone())),
        Box::new(Events(self.tx.clone())),
      )
      .await;
  }

  pub async fn refresh(&self) {
    self.subscribe(&[], SystemTime::now(), None).await;
  }

  async fn next(&mut self, step: &str) -> Batch {
    timeout(Duration::from_secs(5), self.rx.recv())
      .await
      .expect(step)
      .expect("watch closed")
  }

  pub async fn changed(&mut self, files: &[&str], step: &str) {
    let expected = (self.fixture.paths(files), FxHashSet::default());
    assert_eq!(self.next(step).await, expected, "{step}");
  }

  pub async fn changed_eventually(&mut self, files: &[&str], step: &str) {
    let expected = self.fixture.paths(files);
    let mut seen = FxHashSet::default();
    while seen.len() < expected.len() {
      let (changed, removed) = self.next(step).await;
      assert!(removed.is_empty(), "{step}: unexpected removal {removed:?}");
      for path in changed {
        assert!(
          expected.contains(&path),
          "{step}: unexpected change {path:?} (expected {expected:?})"
        );
        seen.insert(path);
      }
    }
    assert_eq!(seen, expected, "{step}");
  }

  pub async fn compare(&mut self, fresh: &mut Self, file: &str, step: &str) {
    let expected = (self.fixture.paths(&[file]), FxHashSet::default());
    assert_eq!(fresh.next(step).await, expected, "fresh: {step}");
    assert_eq!(self.next(step).await, expected, "retained: {step}");
  }

  pub async fn removed(&mut self, file: &str) {
    let expected = (FxHashSet::default(), self.fixture.paths(&[file]));
    assert_eq!(self.next("removal").await, expected);
  }

  pub async fn quiet(&mut self) {
    let event = timeout(Duration::from_millis(300), self.rx.recv()).await;
    assert!(event.is_err(), "unexpected notification: {event:?}");
  }

  pub async fn close(self) {
    self.watcher.close().await.expect("close");
  }
}
