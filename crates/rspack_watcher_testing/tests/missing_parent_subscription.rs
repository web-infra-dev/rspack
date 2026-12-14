use std::{
  fs,
  time::{Duration, SystemTime},
};

use notify::{Event, EventKind, event::ModifyKind};
use rspack_paths::{AssertUtf8, InternedPath, Utf8Path};
use rspack_watcher::{
  FsEventKind, FsWatcherIgnored,
  testing::{DirectoryAnalyzer, ScanHarness},
};

fn changed(analyzer: &DirectoryAnalyzer, path: &Utf8Path) {
  analyzer.on_native_event(
    Event::new(EventKind::Modify(ModifyKind::Any)).add_path(path.as_std_path().into()),
  );
}

async fn expect_entry(analyzer: &mut DirectoryAnalyzer, entry: &InternedPath) {
  let batch = tokio::time::timeout(Duration::from_secs(3), analyzer.next_events())
    .await
    .expect("the parent notification must reach the missing entry");
  assert!(
    batch
      .iter()
      .any(|(path, kind)| path == entry && *kind != FsEventKind::Remove)
  );
}

#[tokio::test]
async fn a_single_parent_notification_recovers_the_deep_missing_entry() {
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("resolve tempdir")
    .assert_utf8();
  let a = root.join("a");
  let b = a.join("b");
  let entry = InternedPath::from(b.join("entry.js"));
  let mut analyzer = DirectoryAnalyzer::default();
  analyzer
    .update(
      Default::default(),
      Default::default(),
      (vec![entry.clone()], vec![]),
    )
    .await
    .expect("register missing file");

  fs::create_dir_all(&b).expect("create both directories");
  fs::write(&entry, "created").expect("create entry");
  // The analyzer has no OS watcher. This is the only event for the entire tree.
  changed(&analyzer, &a);
  expect_entry(&mut analyzer, &entry).await;

  analyzer
    .update(Default::default(), Default::default(), Default::default())
    .await
    .expect("next watch cycle");
  fs::write(&entry, "updated").expect("update entry");
  changed(&analyzer, entry.as_ref());
  expect_entry(&mut analyzer, &entry).await;
}

#[tokio::test]
async fn withdrawing_a_missing_sibling_releases_only_its_own_parent_chain() {
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("resolve tempdir")
    .assert_utf8();
  let shared = InternedPath::from(root.join("a"));
  let b = InternedPath::from(shared.join("b"));
  let c = InternedPath::from(shared.join("c"));
  let left = InternedPath::from(b.join("index.js"));
  let right = InternedPath::from(c.join("index.js"));
  let harness = ScanHarness::new(FsWatcherIgnored::None, false);
  harness
    .update(
      Default::default(),
      Default::default(),
      (vec![left.clone(), right.clone()], vec![]),
      SystemTime::now(),
    )
    .await
    .expect("register siblings");
  assert!(harness.directory_state(&shared).is_some());
  harness
    .update(
      Default::default(),
      Default::default(),
      (vec![], vec![left]),
      SystemTime::now(),
    )
    .await
    .expect("withdraw left sibling");
  assert!(harness.directory_state(&b).is_none());
  assert!(harness.directory_state(&shared).is_some());
  assert!(harness.directory_state(&c).is_some());
  harness
    .update(
      Default::default(),
      Default::default(),
      (vec![], vec![right]),
      SystemTime::now(),
    )
    .await
    .expect("withdraw last sibling");
  assert_eq!(harness.watcher_counts(), (0, (0, 0)));
}

#[tokio::test]
async fn a_regular_file_at_the_directory_name_keeps_the_subscription() {
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("resolve tempdir")
    .assert_utf8();
  let b = root.join("b");
  let entry = InternedPath::from(b.join("entry.js"));
  let marker = InternedPath::from(root.join("marker"));
  fs::write(&marker, "").expect("create marker");
  let mut analyzer = DirectoryAnalyzer::default();
  analyzer
    .update(
      (vec![marker.clone()], vec![]),
      Default::default(),
      (vec![entry.clone()], vec![]),
    )
    .await
    .expect("register dependencies");
  fs::write(&b, "ordinary file").expect("create b as a file");
  changed(&analyzer, &b);
  changed(&analyzer, marker.as_ref());
  expect_entry(&mut analyzer, &marker).await;

  fs::remove_file(&b).expect("remove ordinary file");
  fs::create_dir(&b).expect("replace file by directory");
  fs::write(&entry, "created").expect("create entry");
  changed(&analyzer, &b);
  expect_entry(&mut analyzer, &entry).await;
}

#[cfg(target_os = "linux")]
mod linux {
  use std::os::unix::fs::MetadataExt;

  use rspack_util::fx_hash::FxHashSet;
  use rspack_watcher::{EventAggregateHandler, EventHandler, FsWatcher, FsWatcherOptions};
  use tokio::sync::mpsc;

  use super::*;

  struct Record(mpsc::UnboundedSender<FxHashSet<String>>);
  impl EventAggregateHandler for Record {
    fn on_event_handle(&self, changed: FxHashSet<String>, _: FxHashSet<String>) {
      self.0.send(changed).expect("send aggregate");
    }
  }
  impl EventHandler for Record {}

  async fn next_watch(
    watcher: &FsWatcher,
    missing: Vec<InternedPath>,
  ) -> mpsc::UnboundedReceiver<FxHashSet<String>> {
    let (tx, rx) = mpsc::unbounded_channel();
    watcher
      .watch(
        (std::iter::empty(), std::iter::empty()),
        (std::iter::empty(), std::iter::empty()),
        (missing.into_iter(), std::iter::empty()),
        SystemTime::now(),
        Box::new(Record(tx.clone())),
        Box::new(Record(tx)),
      )
      .await;
    rx
  }

  async fn expect_change(rx: &mut mpsc::UnboundedReceiver<FxHashSet<String>>, file: &InternedPath) {
    tokio::time::timeout(Duration::from_secs(5), async {
      while let Some(batch) = rx.recv().await {
        if batch.contains(file.as_str()) {
          return;
        }
      }
      panic!("aggregate channel closed");
    })
    .await
    .expect("watcher must deliver entry");
  }

  fn watches_inode(dir: &Utf8Path) -> bool {
    let inode = format!("ino:{:x}", fs::metadata(dir).expect("stat directory").ino());
    fs::read_dir("/proc/self/fdinfo")
      .expect("list descriptors")
      .flatten()
      .any(|entry| {
        fs::read_to_string(entry.path()).is_ok_and(|info| {
          info.lines().any(|line| {
            line.starts_with("inotify wd:") && line.split_whitespace().any(|field| field == inode)
          })
        })
      })
  }

  #[tokio::test]
  async fn a_missing_top_level_directory_can_subscribe_to_root() {
    let temp = tempfile::tempdir().expect("allocate a unique directory name");
    let name = temp.path().file_name().expect("temporary directory name");
    let missing =
      InternedPath::from(Utf8Path::new("/").join(name.to_str().expect("UTF-8 basename")));
    assert!(!missing.exists());
    let harness = ScanHarness::new(FsWatcherIgnored::None, false);
    harness
      .update(
        Default::default(),
        (vec![missing.clone()], vec![]),
        Default::default(),
        SystemTime::now(),
      )
      .await
      .expect("watch top-level directory");
    assert!(harness.directory_state(&InternedPath::from("/")).is_some());
    harness
      .update(
        Default::default(),
        (vec![], vec![missing]),
        Default::default(),
        SystemTime::now(),
      )
      .await
      .expect("unwatch");
    assert_eq!(harness.watcher_counts(), (0, (0, 0)));
  }

  #[tokio::test]
  async fn recovered_directory_is_still_watched_after_next_watch_cycle() {
    let temp = tempfile::tempdir().expect("create tempdir");
    let root = temp
      .path()
      .canonicalize()
      .expect("resolve tempdir")
      .assert_utf8();
    let b = root.join("a/b");
    let entry = InternedPath::from(b.join("entry.js"));
    let watcher = FsWatcher::new(
      FsWatcherOptions {
        aggregate_timeout: Some(10),
        ..Default::default()
      },
      Default::default(),
    );
    let mut first = next_watch(&watcher, vec![entry.clone()]).await;
    fs::create_dir_all(&b).expect("create directories");
    fs::write(&entry, "created").expect("create entry");
    expect_change(&mut first, &entry).await;
    let mut second = next_watch(&watcher, vec![]).await;
    assert!(
      watches_inode(&b),
      "new plan must still cover the recovered directory"
    );
    fs::write(&entry, "updated").expect("edit entry after switching watch plans");
    expect_change(&mut second, &entry).await;
    watcher.close().await.expect("close watcher");
  }
}
