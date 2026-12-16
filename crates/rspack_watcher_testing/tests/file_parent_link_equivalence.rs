#![cfg(unix)]

use std::{
  fs,
  iter::empty,
  os::unix::fs::symlink,
  time::{Duration, UNIX_EPOCH},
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
    self.0.send((changed, removed)).expect("record batch");
  }
}

struct Watch {
  watcher: FsWatcher,
  rx: mpsc::UnboundedReceiver<Batch>,
}

impl Watch {
  async fn start(files: &[&Utf8Path]) -> Self {
    let watcher = FsWatcher::new(
      FsWatcherOptions {
        follow_symlinks: true,
        ..Default::default()
      },
      Default::default(),
    );
    let (tx, rx) = mpsc::unbounded_channel();
    watcher
      .watch(
        (files.iter().copied().map(InternedPath::from), empty()),
        (empty(), empty()),
        (empty(), empty()),
        UNIX_EPOCH,
        Box::new(Events(tx.clone())),
        Box::new(Events(tx)),
      )
      .await;
    let mut watch = Self { watcher, rx };
    // A fresh scan can report both a changed link and a missing file for the same path.
    let (mut initial, removed) = watch.next("initial scan").await;
    initial.extend(removed);
    assert_eq!(initial, paths(files));
    watch
  }

  async fn next(&mut self, step: &str) -> Batch {
    timeout(Duration::from_secs(5), self.rx.recv())
      .await
      .expect(step)
      .expect("watch closed")
  }

  async fn quiet(&mut self) {
    let event = timeout(Duration::from_millis(300), self.rx.recv()).await;
    assert!(event.is_err(), "unexpected B notification: {event:?}");
  }
}

fn paths(files: &[&Utf8Path]) -> FxHashSet<String> {
  files.iter().map(|p| p.to_string()).collect()
}

fn changes(files: &[&Utf8Path]) -> Batch {
  (paths(files), FxHashSet::default())
}

async fn compare_change(live: &mut Watch, fresh: &mut Watch, path: &Utf8Path, step: &str) {
  let reference = fresh.next(step).await;
  assert_eq!(reference, changes(&[path]), "fresh watch: {step}");
  assert_eq!(live.next(step).await, reference, "retained watch: {step}");
}

enum Output {
  Present,
  MissingFile,
  MissingDirectory,
}

async fn compare_after_rollback(output: Output, destination: &str) {
  for shared in [false, true] {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().canonicalize().expect("root").assert_utf8();
    let current = root.join("current");
    let logical = current.join("dist/generated.js");
    let a = root.join("A/dist/generated.js");
    let b = root.join("B/dist/generated.js");
    for file in [&a, &b] {
      fs::create_dir_all(file.parent().expect("dist")).expect("mkdir");
      fs::write(file, "initial").expect("write output");
    }
    symlink("A", &current).expect("current");
    symlink("A", root.join("stable")).expect("stable");
    let mut files = vec![logical.as_path()];
    if shared {
      files.push(b.as_path());
    }
    let mut live = Watch::start(&files).await;
    match output {
      Output::Present => {}
      Output::MissingFile => fs::remove_file(&a).expect("delete output"),
      Output::MissingDirectory => {
        fs::rename(root.join("A/dist"), root.join("old")).expect("move dist")
      }
    }
    if !matches!(output, Output::Present) {
      let removed = (FxHashSet::default(), paths(&[&logical]));
      assert_eq!(live.next("remove A").await, removed);
    }
    for target in ["B", destination] {
      let next = root.join("next");
      symlink(target, &next).expect("stage");
      fs::rename(next, &current).expect("switch current");
      assert_eq!(live.next(target).await, changes(&[&logical]));
      if target == "B" {
        fs::write(&b, "active").expect("edit active B");
        assert_eq!(live.next("edit active B").await, changes(&files));
      }
    }

    let mut fresh = Watch::start(&files).await;
    if matches!(output, Output::MissingDirectory) {
      fs::create_dir(root.join("A/dist")).expect("restore dist");
    }
    if !matches!(output, Output::Present) {
      fs::write(&a, "generated").expect("regenerate A");
      compare_change(&mut live, &mut fresh, &logical, "create A").await;
    }
    fs::write(&a, "edited").expect("edit A");
    compare_change(&mut live, &mut fresh, &logical, "edit A").await;
    fs::write(&b, "obsolete").expect("edit B");
    if shared {
      compare_change(&mut live, &mut fresh, &b, "direct B subscription").await;
    } else {
      tokio::join!(live.quiet(), fresh.quiet());
    }
    live.watcher.close().await.expect("close retained watch");
    fresh.watcher.close().await.expect("close fresh watch");
  }
}

#[tokio::test]
async fn existing_output() {
  compare_after_rollback(Output::Present, "A").await;
}

#[tokio::test]
async fn missing_output() {
  compare_after_rollback(Output::MissingFile, "A").await;
}

#[tokio::test]
async fn missing_output_directory() {
  compare_after_rollback(Output::MissingDirectory, "A").await;
}

#[tokio::test]
async fn existing_output_through_alias() {
  compare_after_rollback(Output::Present, "stable").await;
}

#[tokio::test]
async fn missing_output_through_alias() {
  compare_after_rollback(Output::MissingFile, "stable").await;
}

#[tokio::test]
async fn missing_output_directory_through_alias() {
  compare_after_rollback(Output::MissingDirectory, "stable").await;
}
