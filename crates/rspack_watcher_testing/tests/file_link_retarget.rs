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
  watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      std::time::SystemTime::now(),
      Box::new(Recorder(tx.clone())),
      Box::new(Recorder(tx.clone())),
    )
    .await;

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

      // Old target A must stay silent; subsequent edits to B must notify link.
      fs::write(&target_a, "a-stale").expect("edit old target a");
      let stale = timeout(Duration::from_millis(250), rx.recv()).await;
      assert!(
        stale.is_err(),
        "stale notification for old target A: {stale:?}"
      );
      fs::write(&target_b, "b-after").expect("edit b after watch");
      expect_batch(&mut rx, &[&link], "edit b after watch").await;

      watch_at(&[], &[&link], std::time::SystemTime::now()).await;
      assert_eq!(watcher.index_sizes(), (0, 0));
      watcher.close().await.expect("close");
    }
  }
}

#[tokio::test]
async fn empty_watch_delta_skips_re_resolving_unchanged_symlink_descendants() {
  use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
  };

  use rspack_watcher::{FsWatcherIgnored, IgnoredFn};

  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp.path().canonicalize().expect("root").assert_utf8();
  let real_dir = root.join("real");
  let link_dir = root.join("link");
  fs::create_dir(&real_dir).expect("mkdir real");
  symlink(&real_dir, &link_dir).expect("symlink link -> real");

  let ignored_calls = Arc::new(AtomicUsize::new(0));
  let hop_calls = Arc::new(AtomicUsize::new(0));
  let link_str = link_dir.to_string();
  let calls_cb = Arc::clone(&ignored_calls);
  let hop_cb = Arc::clone(&hop_calls);
  let ignored_fn: IgnoredFn = Arc::new(move |p: String| {
    let calls = Arc::clone(&calls_cb);
    let hops = Arc::clone(&hop_cb);
    let link_str = link_str.clone();
    Box::pin(async move {
      calls.fetch_add(1, Ordering::SeqCst);
      if p == link_str {
        hops.fetch_add(1, Ordering::SeqCst);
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
  let (tx, _rx) = mpsc::unbounded_channel();
  let missing: Vec<InternedPath> = (0..100)
    .map(|i| InternedPath::from(link_dir.join(format!("missing_{i}.js"))))
    .collect();

  watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (missing.clone().into_iter(), std::iter::empty()),
      std::time::SystemTime::now(),
      Box::new(Recorder(tx.clone())),
      Box::new(Recorder(tx.clone())),
    )
    .await;
  // Shared symlink hop must be checked only once across the whole initial batch.
  assert_eq!(hop_calls.load(Ordering::SeqCst), 1);

  ignored_calls.store(0, Ordering::SeqCst);
  watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      std::time::SystemTime::now(),
      Box::new(Recorder(tx.clone())),
      Box::new(Recorder(tx.clone())),
    )
    .await;
  assert_eq!(
    ignored_calls.load(Ordering::SeqCst),
    0,
    "empty watch delta must not re-invoke ignored for unchanged symlink descendants"
  );

  watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), missing.into_iter()),
      std::time::SystemTime::now(),
      Box::new(Recorder(tx.clone())),
      Box::new(Recorder(tx)),
    )
    .await;
  assert_eq!(watcher.index_sizes(), (0, 0));
  watcher.close().await.expect("close");
}

#[tokio::test]
async fn retained_file_link_reachability_change_rebinds_on_next_watch() {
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
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("root").assert_utf8();
    let src = root.join("src");
    let pkg = root.join("pkg");
    let slot = pkg.join("slot");
    fs::create_dir(&src).expect("mkdir src");
    fs::create_dir(&pkg).expect("mkdir pkg");
    fs::create_dir(&slot).expect("mkdir pkg/slot");

    let target_a = pkg.join("a.js");
    let marker = src.join("marker.js");
    let link = src.join("link.js");
    let dir_link = src.join("dir_link.js");
    let staged = src.join(".next");
    let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    for p in [&target_a, &marker] {
      fs::write(p, "init").expect("write file");
      fs::File::options()
        .write(true)
        .open(p)
        .expect("open aged file")
        .set_modified(old)
        .expect("age file");
    }
    symlink(&target_a, &link).expect("link -> pkg/a.js");
    set_old_symlink_mtime(&link);
    symlink(format!("{slot}/"), &dir_link).expect("dir_link -> pkg/slot/");
    set_old_symlink_mtime(&dir_link);
    #[cfg(target_os = "macos")]
    tokio::time::sleep(Duration::from_millis(500)).await;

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
    let watch_at = |added: &[&Path], removed: &[&Path]| {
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

    watch_at(&[&link, &dir_link, &marker], &[]).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    while rx.try_recv().is_ok() {}

    // 1. Replace `link -> pkg/a.js` with `link -> pkg/a.js/` keeping identical mtime and
    //    normalized paths: `requires_dir` flips false -> true and makes it ENOTDIR.
    symlink(format!("{target_a}/"), &staged).expect("stage link -> pkg/a.js/");
    set_old_symlink_mtime(&staged);
    fs::rename(&staged, &link).expect("replace link with trailing slash");

    // 2. Replace `pkg/slot` directory with a regular file without touching `dir_link -> pkg/slot/`:
    //    `ResolvedLink` is unchanged, only `reachable` flips true -> false.
    fs::remove_dir(&slot).expect("remove pkg/slot dir");
    fs::write(&slot, "now-a-file").expect("write pkg/slot file");
    fs::File::options()
      .write(true)
      .open(&slot)
      .expect("open pkg/slot")
      .set_modified(old)
      .expect("age pkg/slot");
    tokio::time::sleep(Duration::from_millis(200)).await;
    while rx.try_recv().is_ok() {}

    // Empty delta retains both links and must rebind them based on cached hop reachability.
    watch_at(&[], &[]).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    while rx.try_recv().is_ok() {}

    fs::write(&target_a, "a-edited").expect("edit pkg/a.js");
    fs::write(&slot, "slot-edited").expect("edit pkg/slot");
    tokio::time::sleep(Duration::from_millis(250)).await;
    fs::write(&marker, "marker-edited").expect("edit marker");

    expect_batch(
      &mut rx,
      &[&marker],
      "unreachable trailing-slash links must stay silent after retained watch()",
    )
    .await;

    watch_at(&[], &[&link, &dir_link, &marker]).await;
    assert_eq!(watcher.index_sizes(), (0, 0));
    watcher.close().await.expect("close");
  }
}

#[tokio::test]
async fn retained_file_through_ignored_symlink_hop_rebinds_on_next_watch() {
  use std::sync::Arc;

  use rspack_watcher::{FsWatcherIgnored, IgnoredFn};

  for use_async_ignored in [false, true] {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("root").assert_utf8();
    let dir_a = root.join("pkg-a");
    let dir_b = root.join("pkg-b");
    fs::create_dir(&dir_a).expect("mkdir pkg-a");
    fs::create_dir(&dir_b).expect("mkdir pkg-b");

    let file_a = dir_a.join("file.js");
    let file_b = dir_b.join("file.js");
    let current = root.join("current");
    let staged = root.join(".next");
    let logical_file = current.join("file.js");
    let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    for p in [&file_a, &file_b] {
      fs::write(p, "init").expect("write file");
      fs::File::options()
        .write(true)
        .open(p)
        .expect("open aged file")
        .set_modified(old)
        .expect("age file");
    }
    symlink(&dir_a, &current).expect("current -> pkg-a");
    #[cfg(target_os = "macos")]
    tokio::time::sleep(Duration::from_millis(500)).await;

    let ignored = if use_async_ignored {
      let current_str = current.to_string();
      let cb: IgnoredFn = Arc::new(move |p: String| {
        let matched = p == current_str;
        Box::pin(async move { matched })
      });
      FsWatcherIgnored::Function(cb)
    } else {
      FsWatcherIgnored::Regex(rspack_regex::RspackRegex::new(r"/current$").expect("regex"))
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
    let watch_at = |added: &[&Path], removed: &[&Path]| {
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

    watch_at(&[&logical_file], &[]).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    while rx.try_recv().is_ok() {}

    // Switching the ignored hop must not emit an event while idle, because the hop is ignored.
    symlink(&dir_b, &staged).expect("stage current -> pkg-b");
    fs::rename(&staged, &current).expect("switch current -> pkg-b");
    let quiet_switch = timeout(Duration::from_millis(250), rx.recv()).await;
    assert!(
      quiet_switch.is_err(),
      "switching an ignored hop must not fire live events (async={use_async_ignored}): {quiet_switch:?}"
    );

    // Next empty-delta watch() retains `current/file.js` and must rebind it from pkg-a to pkg-b.
    watch_at(&[], &[]).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    while rx.try_recv().is_ok() {}

    fs::write(&file_a, "a-edited").expect("edit old pkg-a/file.js");
    let stale_a = timeout(Duration::from_millis(250), rx.recv()).await;
    assert!(
      stale_a.is_err(),
      "old target pkg-a/file.js must stay quiet after rebind (async={use_async_ignored}): {stale_a:?}"
    );

    fs::write(&file_b, "b-edited").expect("edit new pkg-b/file.js");
    expect_batch(
      &mut rx,
      &[&logical_file],
      "new target pkg-b/file.js must notify logical file after empty-delta watch()",
    )
    .await;

    watch_at(&[], &[&logical_file]).await;
    assert_eq!(watcher.index_sizes(), (0, 0));
    watcher.close().await.expect("close");
  }
}

#[tokio::test]
async fn bulk_removing_missing_under_shared_symlink_hop_preserves_remaining_watchers() {
  let tmp = tempfile::tempdir().expect("tempdir");
  let root = tmp.path().canonicalize().expect("root").assert_utf8();
  let real_dir = root.join("real");
  let link_dir = root.join("link");
  fs::create_dir(&real_dir).expect("mkdir real");
  symlink(&real_dir, &link_dir).expect("symlink link -> real");
  #[cfg(target_os = "macos")]
  tokio::time::sleep(Duration::from_millis(500)).await;

  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      aggregate_timeout: Some(50),
      ..Default::default()
    },
    Default::default(),
  );
  let (tx, mut rx) = mpsc::unbounded_channel();
  let retained = link_dir.join("retained.js");
  let bulk_missing: Vec<InternedPath> = (0..4_000)
    .map(|i| InternedPath::from(link_dir.join(format!("missing_{i}.js"))))
    .collect();

  let mut initial_missing = bulk_missing.clone();
  initial_missing.push(InternedPath::from(&retained));
  watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (initial_missing.into_iter(), std::iter::empty()),
      std::time::SystemTime::now(),
      Box::new(Recorder(tx.clone())),
      Box::new(Recorder(tx.clone())),
    )
    .await;

  // Batch-remove 4,000 missing dependencies sharing the same symlink hop while retaining one.
  watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), bulk_missing.into_iter()),
      std::time::SystemTime::now(),
      Box::new(Recorder(tx.clone())),
      Box::new(Recorder(tx.clone())),
    )
    .await;
  tokio::time::sleep(Duration::from_millis(100)).await;
  while rx.try_recv().is_ok() {}

  // The retained subscription under the shared hop must still fire when created on disk.
  fs::write(real_dir.join("retained.js"), "ok").expect("create retained.js");
  expect_batch(
    &mut rx,
    &[&retained],
    "retained missing dep under shared symlink hop must still fire after bulk removal",
  )
  .await;

  watcher
    .watch(
      (std::iter::empty(), std::iter::empty()),
      (std::iter::empty(), std::iter::empty()),
      (
        std::iter::empty(),
        std::iter::once(InternedPath::from(&retained)),
      ),
      std::time::SystemTime::now(),
      Box::new(Recorder(tx.clone())),
      Box::new(Recorder(tx)),
    )
    .await;
  assert_eq!(watcher.index_sizes(), (0, 0));
  watcher.close().await.expect("close");
}
