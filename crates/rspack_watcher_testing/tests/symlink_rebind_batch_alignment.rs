#![cfg(unix)]

use std::{
  fs,
  os::unix::fs::symlink,
  sync::{Arc, Mutex},
  time::{Duration, SystemTime, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsEventKind, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
  IgnoredFn,
};
use tokio::{sync::mpsc, time::timeout};

type Batch = (FxHashSet<String>, FxHashSet<String>);

#[derive(Clone)]
struct Recorder {
  batches: mpsc::UnboundedSender<Batch>,
  raw: Arc<Mutex<Vec<(String, FsEventKind)>>>,
}

impl Recorder {
  fn new() -> (Self, mpsc::UnboundedReceiver<Batch>) {
    let (tx, rx) = mpsc::unbounded_channel();
    (
      Self {
        batches: tx,
        raw: Arc::new(Mutex::new(Vec::new())),
      },
      rx,
    )
  }

  fn clear_raw(&self) {
    self.raw.lock().expect("raw poisoned").clear();
  }

  fn has_raw_for(&self, path: &Path) -> bool {
    self
      .raw
      .lock()
      .expect("raw poisoned")
      .iter()
      .any(|(p, _)| p == path.as_str())
  }
}

impl EventAggregateHandler for Recorder {
  fn on_event_handle(&self, changed: FxHashSet<String>, deleted: FxHashSet<String>) {
    let _ = self.batches.send((changed, deleted));
  }
}

impl EventHandler for Recorder {
  fn on_change(&self, path: String) -> rspack_error::Result<()> {
    self
      .raw
      .lock()
      .expect("raw poisoned")
      .push((path, FsEventKind::Change));
    Ok(())
  }

  fn on_delete(&self, path: String) -> rspack_error::Result<()> {
    self
      .raw
      .lock()
      .expect("raw poisoned")
      .push((path, FsEventKind::Remove));
    Ok(())
  }
}

fn age_path(path: &Path) {
  let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  fs::File::open(path)
    .expect("open path for aging")
    .set_modified(old)
    .expect("set aged mtime");
}

fn age_symlink(path: &Path) {
  let status = std::process::Command::new("touch")
    .args(["-h", "-t", "202001010000", path.as_str()])
    .status()
    .expect("touch -h symlink");
  assert!(status.success());
}

fn point_symlink(root: &Path, link: &Path, target: &Path, aged: bool) {
  let staged = root.join(".staged-link");
  let _ = fs::remove_file(&staged);
  symlink(target, &staged).expect("stage symlink");
  if aged {
    age_symlink(&staged);
  }
  fs::rename(&staged, link).expect("replace symlink");
}

fn intern(path: &Path) -> InternedPath {
  InternedPath::from(path)
}

async fn wait_pending_changed(watcher: &FsWatcher, expected: &[&Path]) {
  let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
  loop {
    let (changed, _) = watcher.peek_aggregated();
    if expected.iter().all(|p| changed.contains(p.as_str())) {
      return;
    }
    assert!(
      tokio::time::Instant::now() < deadline,
      "timed out waiting for pending changed {expected:?}, got {changed:?}"
    );
    tokio::time::sleep(Duration::from_millis(20)).await;
  }
}

fn make_watcher(use_async_ignored: bool) -> FsWatcher {
  let ignored = if use_async_ignored {
    let f: IgnoredFn = Arc::new(|_| Box::pin(async { false }));
    FsWatcherIgnored::Function(f)
  } else {
    FsWatcherIgnored::None
  };
  FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      aggregate_timeout: Some(50),
      ..Default::default()
    },
    ignored,
  )
}

#[tokio::test]
async fn swapping_two_retained_symlinks_does_not_replay_consumed_edits() {
  #[derive(Clone, Copy, Debug, PartialEq, Eq)]
  enum Mode {
    Files,
    Directories,
    SameParent,
    Direct,
    Quiet,
  }

  let cases = [
    (Mode::Files, false),
    (Mode::Files, true),
    (Mode::Directories, false),
    (Mode::Directories, true),
    (Mode::SameParent, false),
    (Mode::Direct, false),
    (Mode::Quiet, false),
  ];

  for (mode, use_async_ignored) in cases {
    let dirs = mode == Mode::Directories;
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("root").assert_utf8();
    let src = root.join("src");
    let dir_a = root.join("A");
    let dir_b = root.join("B");
    fs::create_dir(&src).expect("mkdir src");
    fs::create_dir(&dir_a).expect("mkdir A");
    fs::create_dir(&dir_b).expect("mkdir B");

    let file_a = dir_a.join("a.js");
    let file_b = if mode == Mode::SameParent {
      dir_a.join("b.js")
    } else {
      dir_b.join("b.js")
    };
    fs::write(&file_a, "old-a").expect("write a");
    fs::write(&file_b, "old-b").expect("write b");
    age_path(&file_a);
    age_path(&file_b);

    let target_a = if dirs { &dir_a } else { &file_a };
    let target_b = if dirs { &dir_b } else { &file_b };
    let left = src.join("left");
    let right = src.join("right");
    point_symlink(&root, &left, target_a, true);
    point_symlink(&root, &right, target_b, true);
    age_path(&src);
    age_path(&dir_a);
    age_path(&dir_b);
    #[cfg(target_os = "macos")]
    tokio::time::sleep(Duration::from_millis(500)).await;

    let watcher = make_watcher(use_async_ignored);
    let (rec, mut rx) = Recorder::new();
    let deps: Vec<InternedPath> = if mode == Mode::Direct {
      vec![
        intern(&left),
        intern(&right),
        intern(target_a),
        intern(target_b),
      ]
    } else {
      vec![intern(&left), intern(&right)]
    };

    let watch_at = |add: Vec<InternedPath>, rm: Vec<InternedPath>, start: SystemTime| {
      let (files, directories) = if dirs {
        ((vec![], vec![]), (add, rm))
      } else {
        ((add, rm), (vec![], vec![]))
      };
      watcher.watch(
        (files.0.into_iter(), files.1.into_iter()),
        (directories.0.into_iter(), directories.1.into_iter()),
        (std::iter::empty(), std::iter::empty()),
        start,
        Box::new(rec.clone()),
        Box::new(rec.clone()),
      )
    };

    watch_at(deps.clone(), vec![], SystemTime::now()).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    while rx.try_recv().is_ok() {}

    watcher.pause().expect("pause");
    let build_start = SystemTime::now();
    tokio::time::sleep(Duration::from_millis(60)).await;

    point_symlink(&root, &left, target_b, true);
    point_symlink(&root, &right, target_a, true);
    if mode != Mode::Quiet {
      fs::write(&file_a, "edit-a").expect("edit a");
      fs::write(&file_b, "edit-b").expect("edit b");
      wait_pending_changed(&watcher, &[&left, &right]).await;
    } else {
      tokio::time::sleep(Duration::from_millis(250)).await;
    }

    let (pending_changed, _) = watcher.take_aggregated();
    for alias in [&left, &right] {
      assert_eq!(
        pending_changed.contains(alias.as_str()),
        mode != Mode::Quiet,
        "pending mismatch for {alias} ({mode:?}, async={use_async_ignored}): {pending_changed:?}"
      );
    }
    rec.clear_raw();
    while rx.try_recv().is_ok() {}

    watch_at(vec![], vec![], build_start).await;
    let replay = timeout(Duration::from_millis(350), rx.recv()).await;
    assert!(
      replay.is_err(),
      "swapping retained symlinks must not replay consumed edits ({mode:?}, async={use_async_ignored}): {replay:?}"
    );
    assert!(
      !rec.has_raw_for(&left) && !rec.has_raw_for(&right),
      "swapping retained symlinks must not emit raw events ({mode:?}, async={use_async_ignored})"
    );

    // Confirm new routing: B notifies left, A notifies right.
    fs::write(&file_b, "after-b").expect("edit b after refresh");
    let (changed, _) = timeout(Duration::from_secs(5), rx.recv())
      .await
      .expect("edit B batch")
      .expect("watcher closed");
    assert!(
      changed.contains(left.as_str()) && !changed.contains(right.as_str()),
      "editing B must notify left only ({mode:?}): {changed:?}"
    );

    fs::write(&file_a, "after-a").expect("edit a after refresh");
    let (changed, _) = timeout(Duration::from_secs(5), rx.recv())
      .await
      .expect("edit A batch")
      .expect("watcher closed");
    assert!(
      changed.contains(right.as_str()) && !changed.contains(left.as_str()),
      "editing A must notify right only ({mode:?}): {changed:?}"
    );

    watch_at(vec![], deps, SystemTime::now()).await;
    assert_eq!(watcher.index_sizes(), (0, 0));
    watcher.close().await.expect("close");
  }
}

#[tokio::test]
async fn rebind_through_already_watched_hop_does_not_replay_hop_change() {
  #[derive(Clone, Copy, Debug, PartialEq, Eq)]
  enum Mode {
    Files,
    Directories,
    Drop,
    Direct,
    Quiet,
  }

  let cases = [
    (Mode::Files, false),
    (Mode::Files, true),
    (Mode::Directories, false),
    (Mode::Directories, true),
    (Mode::Drop, false),
    (Mode::Direct, false),
    (Mode::Quiet, false),
  ];

  for (mode, use_async_ignored) in cases {
    let dirs = mode == Mode::Directories;
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("root").assert_utf8();
    let src = root.join("src");
    let dir_a = root.join("A");
    let dir_b = root.join("B");
    fs::create_dir(&src).expect("mkdir src");
    fs::create_dir(&dir_a).expect("mkdir A");
    fs::create_dir(&dir_b).expect("mkdir B");

    let file_a = dir_a.join("a.js");
    let file_b = dir_b.join("b.js");
    fs::write(&file_a, "old-a").expect("write a");
    fs::write(&file_b, "old-b").expect("write b");
    age_path(&file_a);
    age_path(&file_b);

    let target_a = if dirs { &dir_a } else { &file_a };
    let target_b = if dirs { &dir_b } else { &file_b };
    let left = src.join("left");
    let right = src.join("right");
    point_symlink(&root, &left, target_a, true);
    point_symlink(&root, &right, target_b, true);
    age_path(&src);
    age_path(&dir_a);
    age_path(&dir_b);
    #[cfg(target_os = "macos")]
    tokio::time::sleep(Duration::from_millis(500)).await;

    let watcher = make_watcher(use_async_ignored);
    let (rec, mut rx) = Recorder::new();
    let watch_at = |add: Vec<InternedPath>, rm: Vec<InternedPath>, start: SystemTime| {
      let (files, directories) = if dirs {
        ((vec![], vec![]), (add, rm))
      } else {
        ((add, rm), (vec![], vec![]))
      };
      watcher.watch(
        (files.0.into_iter(), files.1.into_iter()),
        (directories.0.into_iter(), directories.1.into_iter()),
        (std::iter::empty(), std::iter::empty()),
        start,
        Box::new(rec.clone()),
        Box::new(rec.clone()),
      )
    };

    watch_at(
      vec![intern(&left), intern(&right)],
      vec![],
      SystemTime::now(),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    while rx.try_recv().is_ok() {}

    watcher.pause().expect("pause");
    let build_start = SystemTime::now();
    tokio::time::sleep(Duration::from_millis(60)).await;

    if mode != Mode::Quiet {
      point_symlink(&root, &right, target_b, false);
      wait_pending_changed(&watcher, &[&right]).await;
    }
    let next_left_dest = if mode == Mode::Direct {
      target_b.as_path()
    } else {
      right.as_path()
    };
    point_symlink(&root, &left, next_left_dest, true);
    tokio::time::sleep(Duration::from_millis(200)).await;

    let (pending_changed, _) = watcher.take_aggregated();
    assert_eq!(
      pending_changed.contains(right.as_str()),
      mode != Mode::Quiet,
      "pending right mismatch ({mode:?}, async={use_async_ignored}): {pending_changed:?}"
    );
    assert!(
      !pending_changed.contains(left.as_str()),
      "pending must not contain aged left ({mode:?}): {pending_changed:?}"
    );
    rec.clear_raw();
    while rx.try_recv().is_ok() {}

    let rm = if mode == Mode::Drop {
      vec![intern(&right)]
    } else {
      vec![]
    };
    watch_at(vec![], rm, build_start).await;
    let replay = timeout(Duration::from_millis(350), rx.recv()).await;
    assert!(
      replay.is_err(),
      "rebind through watched hop must stay quiet ({mode:?}, async={use_async_ignored}): {replay:?}"
    );
    assert!(
      !rec.has_raw_for(&left),
      "rebind through watched hop must not emit raw event for left ({mode:?}, async={use_async_ignored})"
    );

    fs::write(&file_b, "after-b").expect("edit b after refresh");
    let (changed, _) = timeout(Duration::from_secs(5), rx.recv())
      .await
      .expect("edit B batch")
      .expect("watcher closed");
    assert!(
      changed.contains(left.as_str()),
      "editing B must notify left ({mode:?}): {changed:?}"
    );
    assert_eq!(
      changed.contains(right.as_str()),
      mode != Mode::Drop,
      "editing B right mismatch ({mode:?}): {changed:?}"
    );

    fs::write(&file_a, "after-a").expect("edit a after refresh");
    let quiet_a = timeout(Duration::from_millis(250), rx.recv()).await;
    assert!(
      quiet_a.is_err(),
      "editing old target A must stay silent ({mode:?}): {quiet_a:?}"
    );

    let cleanup = if mode == Mode::Drop {
      vec![intern(&left)]
    } else {
      vec![intern(&left), intern(&right)]
    };
    watch_at(vec![], cleanup, SystemTime::now()).await;
    assert_eq!(watcher.index_sizes(), (0, 0));
    watcher.close().await.expect("close");
  }
}
