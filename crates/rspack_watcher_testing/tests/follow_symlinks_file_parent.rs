#![cfg(target_os = "linux")]

use std::{
  fs,
  iter::empty,
  os::unix::fs::symlink,
  sync::Arc,
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
};
use tokio::{sync, time::timeout};

type Batch = (FxHashSet<String>, FxHashSet<String>);
struct Events(sync::mpsc::UnboundedSender<Batch>);

impl EventHandler for Events {}

impl EventAggregateHandler for Events {
  fn on_event_handle(&self, changed: FxHashSet<String>, deleted: FxHashSet<String>) {
    self.0.send((changed, deleted)).expect("send batch");
  }
}

enum Restore {
  Empty,
  Populated,
  BeforeProcessingRemoval,
}

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn create_file_after_recreating_empty_parent() {
  check_recovery(Restore::Empty).await;
}

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn move_parent_with_aged_file_into_place() {
  check_recovery(Restore::Populated).await;
}

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn replace_parent_before_processing_removal() {
  check_recovery(Restore::BeforeProcessingRemoval).await;
}

async fn check_recovery(restore: Restore) {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp.path().canonicalize().expect("root").assert_utf8();
  let pkg = root.join("ext/pkg");
  let target = pkg.join("real.js");
  let staging = root.join("staging");
  let app = root.join("app");
  fs::create_dir(&app).expect("create app");
  fs::create_dir_all(&pkg).expect("create pkg");
  let write_aged = |file: &Utf8Path| {
    fs::write(file, file.as_str()).expect("write file");
    fs::File::open(file)
      .expect("open")
      .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(60))
      .expect("age file");
  };
  write_aged(&target);
  let entry = app.join("entry.js");
  symlink(&target, &entry).expect("link entry");
  let mut files = vec![InternedPath::from(entry)];
  if matches!(restore, Restore::Populated) {
    let shared = app.join("shared.js");
    symlink(&target, &shared).expect("link shared");
    files.extend([InternedPath::from(shared), InternedPath::from(&target)]);
  }
  let expected: FxHashSet<_> = files.iter().map(|p| p.as_str().to_owned()).collect();

  // Hold disk events before lstat until the replacement is in place.
  let gate = Arc::new(sync::Mutex::new(()));
  let filter = Arc::clone(&gate);
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      aggregate_timeout: Some(50),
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
  let (tx, mut rx) = sync::mpsc::unbounded_channel();
  let watch = |add: &[InternedPath], remove: &[InternedPath]| {
    watcher.watch(
      (add.iter().cloned(), remove.iter().cloned()),
      (empty(), empty()),
      (empty(), empty()),
      SystemTime::now() + Duration::from_secs(60),
      Box::new(Events(tx.clone())),
      Box::new(Events(tx.clone())),
    )
  };
  watch(&files, &[]).await;
  let wait = Duration::from_secs(5);
  let quiet = Duration::from_millis(250);
  for _ in 0..2 {
    if !matches!(restore, Restore::Empty) {
      fs::create_dir(&staging).expect("create staging");
      write_aged(&staging.join("real.js"));
    }
    if matches!(restore, Restore::BeforeProcessingRemoval) {
      let _guard = gate.lock().await;
      fs::remove_dir_all(&pkg).expect("remove pkg");
      fs::rename(&staging, &pkg).expect("replace pkg");
    } else {
      fs::remove_dir_all(&pkg).expect("remove pkg");
      let removed = timeout(wait, rx.recv()).await.expect("removal");
      assert_eq!(removed, Some((FxHashSet::default(), expected.clone())));
      if matches!(restore, Restore::Empty) {
        fs::create_dir(&pkg).expect("restore empty pkg");
        assert!(timeout(quiet, rx.recv()).await.is_err());
        fs::write(&target, "restored").expect("restore file");
      } else {
        fs::rename(&staging, &pkg).expect("move pkg back");
      }
    }
    let changes = Some((expected.clone(), FxHashSet::default()));
    assert_eq!(timeout(wait, rx.recv()).await.expect("recovery"), changes);
    fs::write(pkg.join("unrelated.js"), "sibling").expect("write sibling");
    assert!(timeout(quiet, rx.recv()).await.is_err());
    fs::write(&target, "edited").expect("edit target");
    let edited = timeout(wait, rx.recv()).await.expect("subsequent edit");
    assert_eq!(edited, changes);
  }

  watch(&[], &files).await;
  assert_eq!(watcher.index_sizes(), (0, 0));
  watcher.close().await.expect("close watcher");
}
