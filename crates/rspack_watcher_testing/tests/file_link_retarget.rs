#![cfg(unix)]

use std::{
  fs,
  os::unix::fs::symlink,
  time::{Duration, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{EventAggregateHandler, EventHandler, FsWatcher, FsWatcherOptions};
use tokio::{sync::mpsc, time::timeout};

type Batch = (FxHashSet<String>, FxHashSet<String>);
struct Recorder(mpsc::UnboundedSender<Batch>);

impl EventAggregateHandler for Recorder {
  fn on_event_handle(&self, changed: FxHashSet<String>, deleted: FxHashSet<String>) {
    let _ = self.0.send((changed, deleted));
  }
}

impl EventHandler for Recorder {}

async fn expect_batch(rx: &mut mpsc::UnboundedReceiver<Batch>, paths: &[&Path], step: &str) {
  let batch = timeout(Duration::from_secs(5), rx.recv()).await;
  let changed = paths.iter().map(|p| p.to_string()).collect();
  let expected = (changed, FxHashSet::default());
  assert_eq!(batch.expect(step), Some(expected), "{step}");
}

async fn retarget(shared: bool) {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp.path().canonicalize().expect("root").assert_utf8();
  let entry = root.join("src/entry.js");
  let alias = root.join("src/alias.js");
  let staged = root.join("src/.next");
  let v1 = root.join("pkg-v1/index.js");
  let v2 = root.join("pkg-v2/index.js");
  for dir in ["src", "pkg-v1", "pkg-v2"] {
    fs::create_dir(root.join(dir)).expect("mkdir");
  }
  fs::write(&v1, "one").expect("v1");
  fs::write(&v2, "two").expect("v2");
  symlink(&v1, &entry).expect("entry");
  let mut files = vec![entry.as_path()];
  if shared {
    #[cfg(target_os = "macos")]
    fs::File::open(&v1)
      .expect("open v1")
      // Use a 1 ms mtime to narrow FS_ACCURACY to 10 ms during the initial scan.
      .set_modified(UNIX_EPOCH + Duration::from_millis(1))
      .expect("set v1 mtime");
    symlink(&v1, &alias).expect("alias");
    files.extend([alias.as_path(), v1.as_path()]);
  }

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      ..Default::default()
    },
    Default::default(),
  );
  let (tx, mut rx) = mpsc::unbounded_channel();
  let watch = |added: &[&Path], removed: &[&Path]| {
    watcher.watch(
      (
        added.iter().copied().map(InternedPath::from),
        removed.iter().copied().map(InternedPath::from),
      ),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      UNIX_EPOCH,
      Box::new(Recorder(tx.clone())),
      Box::new(Recorder(tx.clone())),
    )
  };
  watch(&files, &[]).await;
  expect_batch(&mut rx, &files, "initial scan").await;
  symlink(&v2, &staged).expect("stage v2");
  fs::rename(&staged, &entry).expect("replace link");
  expect_batch(&mut rx, &[&entry], "retarget").await;

  if shared {
    fs::write(&v1, "old").expect("edit v1");
    expect_batch(&mut rx, &[&alias, &v1], "remaining v1 subscriptions").await;
  }
  fs::write(&v2, "new").expect("edit v2");
  expect_batch(&mut rx, &[&entry], "edit v2").await;
  if !shared {
    fs::write(&v1, "old").expect("edit v1");
    let stale = timeout(Duration::from_millis(300), rx.recv()).await;
    assert!(stale.is_err(), "unexpected v1 notification: {stale:?}");
  }
  watch(&[], &files).await;
  assert_eq!(watcher.index_sizes(), (0, 0));
  watcher.close().await.expect("close");
}

#[tokio::test]
async fn file_link_moves_to_new_target() {
  retarget(false).await;
}

#[tokio::test]
async fn file_link_leaves_shared_target_subscribed() {
  retarget(true).await;
}

#[tokio::test]
async fn file_link_replaced_with_same_mtime_rebinds_on_next_watch() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp.path().canonicalize().expect("root").assert_utf8();
  let src = root.join("src");
  let dir_a = root.join("pkg-a");
  let dir_b = root.join("pkg-b");
  for dir in [&src, &dir_a, &dir_b] {
    fs::create_dir(dir).expect("mkdir");
  }
  let target_a = dir_a.join("index.js");
  let target_b = dir_b.join("index.js");
  let link = src.join("entry.js");
  let staged = src.join(".next");
  fs::write(&target_a, "a1").expect("write a");
  fs::write(&target_b, "b1").expect("write b");
  symlink(&target_a, &link).expect("link -> a");
  let set_old_symlink_mtime = |path: &Path| {
    let status = std::process::Command::new("touch")
      .args(["-h", "-t", "202001010000", path.as_str()])
      .status()
      .expect("run touch -h");
    assert!(status.success(), "touch -h failed for {path}");
  };
  set_old_symlink_mtime(&link);

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      aggregate_timeout: Some(50),
      ..Default::default()
    },
    Default::default(),
  );
  let (tx, mut rx) = mpsc::unbounded_channel();
  let watch_call = |added: &[&Path], removed: &[&Path]| {
    watcher.watch(
      (
        added.iter().copied().map(InternedPath::from),
        removed.iter().copied().map(InternedPath::from),
      ),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      std::time::SystemTime::now(),
      Box::new(Recorder(tx.clone())),
      Box::new(Recorder(tx.clone())),
    )
  };
  watch_call(&[&link], &[]).await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  while rx.try_recv().is_ok() {}

  // Atomically replace link -> a with link -> b carrying the exact same historical mtime.
  symlink(&target_b, &staged).expect("stage link -> b");
  set_old_symlink_mtime(&staged);
  fs::rename(&staged, &link).expect("replace link");
  tokio::time::sleep(Duration::from_millis(200)).await;
  while rx.try_recv().is_ok() {}

  // Re-calling watch() with retained dependencies must re-resolve the symlink.
  watch_call(&[], &[]).await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  while rx.try_recv().is_ok() {}

  // Old target A must no longer trigger notifications.
  fs::write(&target_a, "a2").expect("edit old target a");
  let stale = timeout(Duration::from_millis(300), rx.recv()).await;
  assert!(
    stale.is_err(),
    "stale notification for old target A: {stale:?}"
  );

  // New target B must trigger notifications for link.
  fs::write(&target_b, "b2").expect("edit new target b");
  expect_batch(&mut rx, &[&link], "edit new target b").await;

  watch_call(&[], &[&link]).await;
  assert_eq!(watcher.index_sizes(), (0, 0));
  watcher.close().await.expect("close");
}

#[tokio::test]
async fn stale_async_rebind_does_not_overwrite_rewatched_symlink_target() {
  use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
  };

  use rspack_watcher::{FsWatcherIgnored, IgnoredFn};
  use tokio::sync::Notify;

  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp.path().canonicalize().expect("root").assert_utf8();
  let src = root.join("src");
  let dir_a = root.join("pkg-a");
  let dir_b = root.join("pkg-b");
  let dir_c = root.join("pkg-c");
  for dir in [&src, &dir_a, &dir_b, &dir_c] {
    fs::create_dir(dir).expect("mkdir");
  }
  let target_a = dir_a.join("index.js");
  let target_b = dir_b.join("index.js");
  let target_c = dir_c.join("index.js");
  let link = src.join("entry.js");
  let staged = src.join(".next");
  fs::write(&target_a, "a1").expect("write a");
  fs::write(&target_b, "b1").expect("write b");
  fs::write(&target_c, "c1").expect("write c");
  symlink(&target_a, &link).expect("link -> a");

  let target_b_str = target_b.to_string();
  let gate_armed = Arc::new(AtomicBool::new(true));
  let entered = Arc::new(Notify::new());
  let release = Arc::new(Notify::new());
  let entered_cb = Arc::clone(&entered);
  let release_cb = Arc::clone(&release);
  let gate_armed_cb = Arc::clone(&gate_armed);
  let ignored_fn: IgnoredFn = Arc::new(move |p: String| {
    let target_b_str = target_b_str.clone();
    let entered = Arc::clone(&entered_cb);
    let release = Arc::clone(&release_cb);
    let gate_armed = Arc::clone(&gate_armed_cb);
    Box::pin(async move {
      if p == target_b_str && gate_armed.swap(false, Ordering::SeqCst) {
        entered.notify_one();
        release.notified().await;
      }
      false
    })
  });

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      aggregate_timeout: Some(50),
      ..Default::default()
    },
    FsWatcherIgnored::Function(ignored_fn),
  );
  let (tx, mut rx) = mpsc::unbounded_channel();
  let watch_call = |added: &[&Path], removed: &[&Path]| {
    watcher.watch(
      (
        added.iter().copied().map(InternedPath::from),
        removed.iter().copied().map(InternedPath::from),
      ),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      std::time::SystemTime::now(),
      Box::new(Recorder(tx.clone())),
      Box::new(Recorder(tx.clone())),
    )
  };

  // 1. Watch link -> A.
  watch_call(&[&link], &[]).await;
  tokio::time::sleep(Duration::from_millis(200)).await;
  while rx.try_recv().is_ok() {}

  // 2. Retarget link -> B and hold B's async ignored callback mid-flight.
  symlink(&target_b, &staged).expect("stage link -> b");
  fs::rename(&staged, &link).expect("replace link -> b");
  timeout(Duration::from_secs(5), entered.notified())
    .await
    .expect("rebind for B entered ignored callback");

  // 3. Unwatch link, retarget link -> C, rewatch link, and run another watch()
  //    (which previously bumped the fresh subscription's rebind_seq back to 1).
  watch_call(&[], &[&link]).await;
  symlink(&target_c, &staged).expect("stage link -> c");
  fs::rename(&staged, &link).expect("replace link -> c");
  watch_call(&[&link], &[]).await;
  watch_call(&[], &[]).await;

  // 4. Release the stale rebind for B and give the actor time to process it.
  release.notify_waiters();
  tokio::time::sleep(Duration::from_millis(250)).await;
  while rx.try_recv().is_ok() {}

  // 5. Editing old target B must stay silent; editing current target C must notify link.
  fs::write(&target_b, "b2").expect("edit stale target b");
  let stale = timeout(Duration::from_millis(300), rx.recv()).await;
  assert!(
    stale.is_err(),
    "stale rebind overwrote subscription to B: {stale:?}"
  );

  fs::write(&target_c, "c2").expect("edit current target c");
  expect_batch(&mut rx, &[&link], "edit current target c").await;

  watch_call(&[], &[&link]).await;
  assert_eq!(watcher.index_sizes(), (0, 0));
  watcher.close().await.expect("close");
}

#[tokio::test]
async fn rebind_with_build_start_time_detects_edits_made_during_build() {
  use std::sync::Arc;

  use rspack_watcher::{FsWatcherIgnored, IgnoredFn};

  let set_old_symlink_mtime = |path: &Path| {
    let status = std::process::Command::new("touch")
      .args(["-h", "-t", "202001010000", path.as_str()])
      .status()
      .expect("run touch -h");
    assert!(status.success(), "touch -h failed for {path}");
  };

  for use_async_ignored in [false, true] {
    for edit_during_build in [false, true] {
      let tmp = tempfile::tempdir().expect("tempdir");
      let root = tmp.path().canonicalize().expect("root").assert_utf8();
      let src = root.join("src");
      let dir_a = root.join("pkg-a");
      let dir_b = root.join("pkg-b");
      for dir in [&src, &dir_a, &dir_b] {
        fs::create_dir(dir).expect("mkdir");
      }
      let target_a = dir_a.join("index.js");
      let target_b = dir_b.join("index.js");
      let link = src.join("entry.js");
      let staged = src.join(".next");
      let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
      fs::write(&target_a, "a1").expect("write a");
      fs::write(&target_b, "b1").expect("write b");
      for p in [&target_a, &target_b] {
        fs::File::options()
          .write(true)
          .open(p)
          .expect("open aged target")
          .set_modified(old)
          .expect("age target");
      }
      symlink(&target_a, &link).expect("link -> a");
      set_old_symlink_mtime(&link);

      let ignored = if use_async_ignored {
        let cb: IgnoredFn = Arc::new(|_| Box::pin(async { false }));
        FsWatcherIgnored::Function(cb)
      } else {
        FsWatcherIgnored::None
      };

      let watcher = FsWatcher::new(
        FsWatcherOptions {
          follow_symlinks: true,
          aggregate_timeout: Some(50),
          ..Default::default()
        },
        ignored,
      );
      let (tx, mut rx) = mpsc::unbounded_channel();
      let watch_at = |added: &[&Path], removed: &[&Path], start: std::time::SystemTime| {
        watcher.watch(
          (
            added.iter().copied().map(InternedPath::from),
            removed.iter().copied().map(InternedPath::from),
          ),
          (std::iter::empty(), std::iter::empty()),
          (std::iter::empty(), std::iter::empty()),
          start,
          Box::new(Recorder(tx.clone())),
          Box::new(Recorder(tx.clone())),
        )
      };

      watch_at(&[&link], &[], std::time::SystemTime::now()).await;
      tokio::time::sleep(Duration::from_millis(200)).await;
      while rx.try_recv().is_ok() {}

      watcher.pause().expect("pause");
      let build_start = std::time::SystemTime::now();
      tokio::time::sleep(Duration::from_millis(50)).await;

      symlink(&target_b, &staged).expect("stage link -> b");
      set_old_symlink_mtime(&staged);
      fs::rename(&staged, &link).expect("replace link with same mtime");
      if edit_during_build {
        fs::write(&target_b, "b-during-build").expect("edit b during build");
      }
      tokio::time::sleep(Duration::from_millis(100)).await;

      watch_at(&[], &[], build_start).await;
      if edit_during_build {
        expect_batch(
          &mut rx,
          &[&link],
          "rebind with build_start must report edit made during build",
        )
        .await;
      } else {
        let quiet = timeout(Duration::from_millis(300), rx.recv()).await;
        assert!(
          quiet.is_err(),
          "aged B untouched during build must stay silent (async={use_async_ignored}): {quiet:?}"
        );
      }

      // Subsequent edits to B must continue notifying link.
      fs::write(&target_b, "b-after").expect("edit b after watch");
      expect_batch(&mut rx, &[&link], "edit b after watch").await;

      watch_at(&[], &[&link], std::time::SystemTime::now()).await;
      assert_eq!(watcher.index_sizes(), (0, 0));
      watcher.close().await.expect("close");
    }
  }
}

#[tokio::test]
async fn sync_retained_rebind_rejects_stale_async_rebind() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp.path().canonicalize().expect("root").assert_utf8();
  let src = root.join("src");
  let targets = root.join("targets");
  fs::create_dir(&src).expect("mkdir src");
  fs::create_dir(&targets).expect("mkdir targets");

  let target_a = targets.join("a.js");
  let target_b = targets.join("b.js");
  let target_c = targets.join("c.js");
  fs::write(&target_a, "a1").expect("write a");
  fs::write(&target_b, "b1").expect("write b");
  fs::write(&target_c, "c1").expect("write c");

  let link = src.join("link.js");
  let staged = src.join(".staged");
  symlink(&target_a, &link).expect("link -> a");

  let set_old_symlink_mtime = |path: &Path| {
    let status = std::process::Command::new("touch")
      .args(["-h", "-t", "202001010000", path.as_str()])
      .status()
      .expect("touch -h");
    assert!(status.success());
  };
  set_old_symlink_mtime(&link);
  let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  for p in [&target_a, &target_b, &target_c] {
    fs::File::open(p)
      .expect("open target")
      .set_modified(old)
      .expect("age target");
  }
  #[cfg(target_os = "macos")]
  tokio::time::sleep(Duration::from_millis(500)).await;

  // Use FsWatcherIgnored::None so watch() runs the synchronous retained_rebinds path.
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      aggregate_timeout: Some(50),
      ..Default::default()
    },
    rspack_watcher::FsWatcherIgnored::None,
  );
  let (tx, mut rx) = mpsc::unbounded_channel();
  let watch_call = |added: &[&Path], removed: &[&Path]| {
    watcher.watch(
      (
        added.iter().copied().map(InternedPath::from),
        removed.iter().copied().map(InternedPath::from),
      ),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      std::time::SystemTime::now(),
      Box::new(Recorder(tx.clone())),
      Box::new(Recorder(tx.clone())),
    )
  };

  // 1. Watch link -> A and capture its pre-sync rebind_seq.
  watch_call(&[&link], &[]).await;
  tokio::time::sleep(Duration::from_millis(150)).await;
  while rx.try_recv().is_ok() {}
  let pre_sync_seq = watcher
    .logical_file_rebind_seq_for_test(InternedPath::from(&link))
    .expect("link has logical file subscription");

  // 2. Retarget link -> C while paused with the same mtime, then run synchronous watch()
  //    so retained_rebinds rebinds link -> C synchronously.
  watcher.pause().expect("pause");
  symlink(&target_c, &staged).expect("stage link -> c");
  set_old_symlink_mtime(&staged);
  fs::rename(&staged, &link).expect("replace link -> c");
  watch_call(&[], &[]).await;

  // 3. Deliver a stale async LogicalRebindDone (for B, carrying pre-sync seq).
  watcher.send_logical_file_rebind_done_for_test(
    InternedPath::from(&link),
    InternedPath::from(&target_b),
    vec![InternedPath::from(&link)],
    pre_sync_seq,
  );
  let _ = watcher.index_sizes();

  // 4. Editing stale target B must stay silent; editing current target C must notify link.
  fs::write(&target_b, "b2").expect("edit stale target b");
  let stale = timeout(Duration::from_millis(300), rx.recv()).await;
  assert!(
    stale.is_err(),
    "stale async rebind overwrote sync rebind to B: {stale:?}"
  );

  fs::write(&target_c, "c2").expect("edit current target c");
  expect_batch(&mut rx, &[&link], "edit current target c").await;

  watch_call(&[], &[&link]).await;
  assert_eq!(watcher.index_sizes(), (0, 0));
  watcher.close().await.expect("close");
}
