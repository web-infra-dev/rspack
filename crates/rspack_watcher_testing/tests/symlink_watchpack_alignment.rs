#![cfg(unix)]

use std::{
  fs,
  os::unix::fs::symlink,
  sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
  },
  time::{Duration, SystemTime, UNIX_EPOCH},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path, Utf8PathBuf as PathBuf};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsEventKind, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
  IgnoredFn,
};
use tokio::{
  sync::{Notify, mpsc},
  time::timeout,
};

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

  fn raw_for(&self, path: &Path) -> Vec<FsEventKind> {
    self
      .raw
      .lock()
      .expect("raw poisoned")
      .iter()
      .filter(|(p, _)| p == path.as_str())
      .map(|(_, k)| *k)
      .collect()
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

fn intern(path: &Path) -> InternedPath {
  InternedPath::from(path)
}

fn age_path(path: &Path) {
  fs::File::open(path)
    .expect("open path for aging")
    .set_modified(UNIX_EPOCH + Duration::from_secs(1_600_000_000))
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

fn make_watcher(ignored: FsWatcherIgnored) -> FsWatcher {
  FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      aggregate_timeout: Some(50),
      ..Default::default()
    },
    ignored,
  )
}

fn async_noop_ignored(use_async: bool) -> FsWatcherIgnored {
  if use_async {
    let f: IgnoredFn = Arc::new(|_| Box::pin(async { false }));
    FsWatcherIgnored::Function(f)
  } else {
    FsWatcherIgnored::None
  }
}

async fn watch_paths(
  watcher: &FsWatcher,
  rec: &Recorder,
  dirs: bool,
  add: Vec<InternedPath>,
  rm: Vec<InternedPath>,
  start: SystemTime,
) {
  let (files, directories) = if dirs {
    ((vec![], vec![]), (add, rm))
  } else {
    ((add, rm), (vec![], vec![]))
  };
  watcher
    .watch(
      (files.0.into_iter(), files.1.into_iter()),
      (directories.0.into_iter(), directories.1.into_iter()),
      (std::iter::empty(), std::iter::empty()),
      start,
      Box::new(rec.clone()),
      Box::new(rec.clone()),
    )
    .await;
}

async fn wait_pending_changed(watcher: &FsWatcher, expected: &[&Path]) {
  let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
  loop {
    let (changed, _) = watcher.peek_aggregated();
    if expected.iter().all(|p| changed.contains(p.as_str())) {
      tokio::time::sleep(Duration::from_millis(150)).await;
      return;
    }
    assert!(
      tokio::time::Instant::now() < deadline,
      "timed out waiting for pending changed {expected:?}, got {changed:?}"
    );
    tokio::time::sleep(Duration::from_millis(20)).await;
  }
}

async fn next_batch(rx: &mut mpsc::UnboundedReceiver<Batch>, step: &str) -> Batch {
  timeout(Duration::from_secs(5), rx.recv())
    .await
    .expect(step)
    .expect("watcher closed")
}

struct TwoTargetFixture {
  _tmp: tempfile::TempDir,
  root: PathBuf,
  dir_a: PathBuf,
  dir_b: PathBuf,
  file_a: PathBuf,
  file_b: PathBuf,
  left: PathBuf,
  right: PathBuf,
}

impl TwoTargetFixture {
  fn new(dirs: bool) -> Self {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("root").assert_utf8();
    let src = root.join("src");
    let dir_a = root.join("A");
    let dir_b = root.join("B");
    for d in [&src, &dir_a, &dir_b] {
      fs::create_dir(d).expect("mkdir");
    }
    let file_a = dir_a.join("a.js");
    let file_b = dir_b.join("b.js");
    fs::write(&file_a, "old-a").expect("write a");
    fs::write(&file_b, "old-b").expect("write b");
    age_path(&file_a);
    age_path(&file_b);
    let left = src.join("left");
    let right = src.join("right");
    point_symlink(&root, &left, if dirs { &dir_a } else { &file_a }, true);
    point_symlink(&root, &right, if dirs { &dir_b } else { &file_b }, true);
    for d in [&src, &dir_a, &dir_b] {
      age_path(d);
    }
    Self {
      _tmp: tmp,
      root,
      dir_a,
      dir_b,
      file_a,
      file_b,
      left,
      right,
    }
  }

  fn target_a(&self, dirs: bool) -> &Path {
    if dirs { &self.dir_a } else { &self.file_a }
  }

  fn target_b(&self, dirs: bool) -> &Path {
    if dirs { &self.dir_b } else { &self.file_b }
  }
}

#[tokio::test]
async fn adding_symlink_to_watched_target_preserves_physical_entry_order_on_delete() {
  #[derive(Clone, Copy, Debug, PartialEq, Eq)]
  enum Mode {
    Keep,
    Replace,
    Gap,
  }

  for mode in [Mode::Keep, Mode::Replace, Mode::Gap] {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("root").assert_utf8();
    let src = root.join("src");
    let pkg = root.join("pkg");
    fs::create_dir(&src).expect("mkdir src");
    fs::create_dir(&pkg).expect("mkdir pkg");
    let target = pkg.join("a.js");
    let link = src.join("link.js");
    fs::write(&target, "old").expect("write target");
    symlink(&target, &link).expect("create link");
    age_path(&target);
    age_symlink(&link);
    age_path(&src);
    #[cfg(target_os = "macos")]
    tokio::time::sleep(Duration::from_millis(500)).await;

    let watcher = make_watcher(FsWatcherIgnored::None);
    let (rec, mut rx) = Recorder::new();
    let watch_diff = |add_f: Vec<InternedPath>,
                      rm_f: Vec<InternedPath>,
                      add_d: Vec<InternedPath>,
                      rm_d: Vec<InternedPath>| {
      watcher.watch(
        (add_f.into_iter(), rm_f.into_iter()),
        (add_d.into_iter(), rm_d.into_iter()),
        (std::iter::empty(), std::iter::empty()),
        SystemTime::now(),
        Box::new(rec.clone()),
        Box::new(rec.clone()),
      )
    };

    watch_diff(vec![intern(&target)], vec![], vec![intern(&src)], vec![]).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    while rx.try_recv().is_ok() {}

    match mode {
      Mode::Keep => watch_diff(vec![intern(&link)], vec![], vec![], vec![]).await,
      Mode::Replace => watch_diff(vec![intern(&link)], vec![intern(&target)], vec![], vec![]).await,
      Mode::Gap => {
        watch_diff(vec![], vec![intern(&target)], vec![], vec![]).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        watch_diff(vec![intern(&link)], vec![], vec![], vec![]).await;
      }
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    while rx.try_recv().is_ok() {}
    rec.clear_raw();

    fs::remove_file(&target).expect("delete target");
    let (changed, deleted) = next_batch(&mut rx, "delete batch").await;
    let expect_deleted = mode == Mode::Gap;
    assert!(changed.contains(src.as_str()));
    assert_eq!(deleted.contains(target.as_str()), mode == Mode::Keep);
    assert_eq!(deleted.contains(link.as_str()), expect_deleted);
    assert_eq!(changed.contains(link.as_str()), !expect_deleted);
    assert_eq!(
      rec.raw_for(&link).last().copied(),
      Some(if expect_deleted {
        FsEventKind::Remove
      } else {
        FsEventKind::Change
      })
    );

    let tmp_file = root.join("tmp.js");
    fs::write(&tmp_file, "restored").expect("write tmp");
    fs::rename(&tmp_file, &target).expect("restore target");
    let (changed, _) = next_batch(&mut rx, "restore batch").await;
    assert!(changed.contains(link.as_str()) && changed.contains(src.as_str()));

    let rm_f = if mode == Mode::Keep {
      vec![intern(&target), intern(&link)]
    } else {
      vec![intern(&link)]
    };
    watch_diff(vec![], rm_f, vec![], vec![intern(&src)]).await;
    assert_eq!(watcher.index_sizes(), (0, 0));
    watcher.close().await.expect("close");
  }
}

#[tokio::test]
async fn initial_watch_of_dangling_symlink_does_not_invalidate_target_parent() {
  for (is_dir, suffix) in [(false, ""), (true, ""), (true, "/"), (true, "/.")] {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("root").assert_utf8();
    let src = root.join("src");
    let pkg = root.join("pkg");
    fs::create_dir(&src).expect("mkdir src");
    fs::create_dir(&pkg).expect("mkdir pkg");
    let target = pkg.join(if is_dir { "dir" } else { "a.js" });
    let alias = src.join("alias");
    symlink(format!("{target}{suffix}"), &alias).expect("create dangling symlink");
    age_symlink(&alias);
    age_path(&pkg);
    #[cfg(target_os = "macos")]
    tokio::time::sleep(Duration::from_millis(500)).await;

    let watcher = make_watcher(FsWatcherIgnored::None);
    let (rec, mut rx) = Recorder::new();
    let (add_f, add_d) = if is_dir {
      (vec![], vec![intern(&alias), intern(&pkg)])
    } else {
      (vec![intern(&alias)], vec![intern(&pkg)])
    };
    watcher
      .watch(
        (add_f.clone().into_iter(), std::iter::empty()),
        (add_d.clone().into_iter(), std::iter::empty()),
        (std::iter::empty(), std::iter::empty()),
        SystemTime::now(),
        Box::new(rec.clone()),
        Box::new(rec.clone()),
      )
      .await;

    let (changed, deleted) = next_batch(&mut rx, "initial dangling batch").await;
    assert!(deleted.contains(alias.as_str()) && !changed.contains(pkg.as_str()));
    assert!(
      timeout(Duration::from_millis(250), rx.recv())
        .await
        .is_err()
    );

    if is_dir {
      fs::create_dir(&target).expect("mkdir target");
      let (changed, _) = next_batch(&mut rx, "mkdir batch").await;
      assert!(changed.contains(alias.as_str()) && changed.contains(pkg.as_str()));
      let child = target.join("a.js");
      fs::write(&child, "v1").expect("create child");
      let (changed, _) = next_batch(&mut rx, "create child batch").await;
      assert!(changed.contains(alias.as_str()) && changed.contains(pkg.as_str()));
    } else {
      fs::write(&target, "v1").expect("create target");
      let (changed, _) = next_batch(&mut rx, "create target batch").await;
      assert!(changed.contains(alias.as_str()) && changed.contains(pkg.as_str()));
    }

    watcher
      .watch(
        (std::iter::empty(), add_f.into_iter()),
        (std::iter::empty(), add_d.into_iter()),
        (std::iter::empty(), std::iter::empty()),
        SystemTime::now(),
        Box::new(rec.clone()),
        Box::new(rec.clone()),
      )
      .await;
    assert_eq!(watcher.index_sizes(), (0, 0));
    watcher.close().await.expect("close");
  }
}

#[tokio::test]
async fn rebind_to_already_watched_consumed_target_stays_quiet() {
  #[derive(Clone, Copy, Debug, PartialEq, Eq)]
  enum Mode {
    Keep,
    Drop,
    Fresh,
  }

  for (dirs, use_async, mode) in [
    (false, false, Mode::Keep),
    (false, true, Mode::Drop),
    (true, false, Mode::Keep),
    (false, false, Mode::Fresh),
  ] {
    let f = TwoTargetFixture::new(dirs);
    #[cfg(target_os = "macos")]
    tokio::time::sleep(Duration::from_millis(500)).await;

    let watcher = make_watcher(async_noop_ignored(use_async));
    let (rec, mut rx) = Recorder::new();
    let target_b = f.target_b(dirs);
    let init = if mode == Mode::Fresh {
      vec![intern(&f.left)]
    } else {
      vec![intern(&f.left), intern(target_b)]
    };
    watch_paths(&watcher, &rec, dirs, init, vec![], SystemTime::now()).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    while rx.try_recv().is_ok() {}

    watcher.pause().expect("pause");
    let build_start = SystemTime::now();
    tokio::time::sleep(Duration::from_millis(60)).await;
    point_symlink(&f.root, &f.left, target_b, true);
    fs::write(&f.file_b, "B-during-build").expect("edit B");
    if mode != Mode::Fresh {
      wait_pending_changed(&watcher, &[target_b]).await;
    } else {
      tokio::time::sleep(Duration::from_millis(200)).await;
    }

    let (pending, _) = watcher.take_aggregated();
    assert_eq!(pending.contains(target_b.as_str()), mode != Mode::Fresh);
    rec.clear_raw();
    while rx.try_recv().is_ok() {}

    let rm = if mode == Mode::Drop {
      vec![intern(target_b)]
    } else {
      vec![]
    };
    watch_paths(&watcher, &rec, dirs, vec![], rm, build_start).await;

    if mode == Mode::Fresh {
      let (changed, _) = next_batch(&mut rx, "fresh rebind").await;
      assert!(changed.contains(f.left.as_str()));
    } else {
      assert!(
        timeout(Duration::from_millis(300), rx.recv())
          .await
          .is_err()
      );
      assert!(rec.raw_for(&f.left).is_empty());
    }

    fs::write(&f.file_a, "A-stale").expect("edit old target A");
    assert!(
      timeout(Duration::from_millis(250), rx.recv())
        .await
        .is_err(),
      "old target A must stay quiet after rebind"
    );

    fs::write(&f.file_b, "B-after").expect("edit B after");
    let (changed, _) = next_batch(&mut rx, "later edit").await;
    assert!(changed.contains(f.left.as_str()));
    assert_eq!(changed.contains(target_b.as_str()), mode == Mode::Keep);

    let cleanup = if mode == Mode::Keep {
      vec![intern(&f.left), intern(target_b)]
    } else {
      vec![intern(&f.left)]
    };
    watch_paths(&watcher, &rec, dirs, vec![], cleanup, SystemTime::now()).await;
    assert_eq!(watcher.index_sizes(), (0, 0));
    watcher.close().await.expect("close");
  }
}

#[tokio::test]
async fn swapping_two_retained_symlinks_does_not_replay_consumed_edits() {
  for (dirs, use_async) in [(false, false), (true, true)] {
    let f = TwoTargetFixture::new(dirs);
    #[cfg(target_os = "macos")]
    tokio::time::sleep(Duration::from_millis(500)).await;

    let watcher = make_watcher(async_noop_ignored(use_async));
    let (rec, mut rx) = Recorder::new();
    let deps = vec![intern(&f.left), intern(&f.right)];
    watch_paths(
      &watcher,
      &rec,
      dirs,
      deps.clone(),
      vec![],
      SystemTime::now(),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    while rx.try_recv().is_ok() {}

    watcher.pause().expect("pause");
    let build_start = SystemTime::now();
    tokio::time::sleep(Duration::from_millis(60)).await;
    point_symlink(&f.root, &f.left, f.target_b(dirs), true);
    point_symlink(&f.root, &f.right, f.target_a(dirs), true);
    fs::write(&f.file_a, "edit-a").expect("edit a");
    fs::write(&f.file_b, "edit-b").expect("edit b");
    wait_pending_changed(&watcher, &[&f.left, &f.right]).await;

    let (pending, _) = watcher.take_aggregated();
    assert!(pending.contains(f.left.as_str()) && pending.contains(f.right.as_str()));
    rec.clear_raw();
    while rx.try_recv().is_ok() {}

    watch_paths(&watcher, &rec, dirs, vec![], vec![], build_start).await;
    assert!(
      timeout(Duration::from_millis(350), rx.recv())
        .await
        .is_err(),
      "swapping retained symlinks must not replay consumed edits (dirs={dirs}, async={use_async})"
    );
    assert!(rec.raw_for(&f.left).is_empty() && rec.raw_for(&f.right).is_empty());

    fs::write(&f.file_b, "after-b").expect("edit b after");
    let (changed, _) = next_batch(&mut rx, "edit B").await;
    assert!(changed.contains(f.left.as_str()) && !changed.contains(f.right.as_str()));

    fs::write(&f.file_a, "after-a").expect("edit a after");
    let (changed, _) = next_batch(&mut rx, "edit A").await;
    assert!(changed.contains(f.right.as_str()) && !changed.contains(f.left.as_str()));

    watch_paths(&watcher, &rec, dirs, vec![], deps, SystemTime::now()).await;
    assert_eq!(watcher.index_sizes(), (0, 0));
    watcher.close().await.expect("close");
  }
}

#[tokio::test]
async fn rebind_through_already_watched_hop_does_not_replay_hop_change() {
  for (dirs, drop_right, use_async) in [(false, false, false), (true, true, true)] {
    let f = TwoTargetFixture::new(dirs);
    #[cfg(target_os = "macos")]
    tokio::time::sleep(Duration::from_millis(500)).await;

    let watcher = make_watcher(async_noop_ignored(use_async));
    let (rec, mut rx) = Recorder::new();
    let init = vec![intern(&f.left), intern(&f.right)];
    watch_paths(&watcher, &rec, dirs, init, vec![], SystemTime::now()).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    while rx.try_recv().is_ok() {}

    watcher.pause().expect("pause");
    let build_start = SystemTime::now();
    tokio::time::sleep(Duration::from_millis(60)).await;
    point_symlink(&f.root, &f.right, f.target_b(dirs), false);
    wait_pending_changed(&watcher, &[&f.right]).await;
    point_symlink(&f.root, &f.left, &f.right, true);
    tokio::time::sleep(Duration::from_millis(150)).await;

    let (pending, _) = watcher.take_aggregated();
    assert!(pending.contains(f.right.as_str()) && !pending.contains(f.left.as_str()));
    rec.clear_raw();
    while rx.try_recv().is_ok() {}

    let rm = if drop_right {
      vec![intern(&f.right)]
    } else {
      vec![]
    };
    watch_paths(&watcher, &rec, dirs, vec![], rm, build_start).await;
    assert!(
      timeout(Duration::from_millis(350), rx.recv())
        .await
        .is_err(),
      "rebind through watched hop must stay quiet (dirs={dirs}, drop={drop_right}, async={use_async})"
    );
    assert!(rec.raw_for(&f.left).is_empty());

    fs::write(&f.file_b, "after-b").expect("edit b after");
    let (changed, _) = next_batch(&mut rx, "edit B").await;
    assert!(changed.contains(f.left.as_str()));
    assert_eq!(changed.contains(f.right.as_str()), !drop_right);

    fs::write(&f.file_a, "after-a").expect("edit a after");
    assert!(
      timeout(Duration::from_millis(250), rx.recv())
        .await
        .is_err()
    );

    let cleanup = if drop_right {
      vec![intern(&f.left)]
    } else {
      vec![intern(&f.left), intern(&f.right)]
    };
    watch_paths(&watcher, &rec, dirs, vec![], cleanup, SystemTime::now()).await;
    assert_eq!(watcher.index_sizes(), (0, 0));
    watcher.close().await.expect("close");
  }
}

#[tokio::test]
async fn async_watch_rebind_does_not_drop_mid_batch_target_edit() {
  for dirs in [false, true] {
    let f = TwoTargetFixture::new(dirs);
    #[cfg(target_os = "macos")]
    tokio::time::sleep(Duration::from_millis(500)).await;

    let gate_armed = Arc::new(AtomicBool::new(false));
    let gate_entered = Arc::new(Notify::new());
    let gate_release = Arc::new(Notify::new());
    let gate_path = f.target_a(dirs).to_string();
    let (armed_cb, entered_cb, release_cb) = (
      Arc::clone(&gate_armed),
      Arc::clone(&gate_entered),
      Arc::clone(&gate_release),
    );
    let ignored_fn: IgnoredFn = Arc::new(move |p: String| {
      let (gate_path, armed, entered, release) = (
        gate_path.clone(),
        Arc::clone(&armed_cb),
        Arc::clone(&entered_cb),
        Arc::clone(&release_cb),
      );
      Box::pin(async move {
        if p == gate_path && armed.swap(false, Ordering::SeqCst) {
          entered.notify_one();
          release.notified().await;
        }
        false
      })
    });

    let watcher = Arc::new(make_watcher(FsWatcherIgnored::Function(ignored_fn)));
    let (rec, mut rx) = Recorder::new();
    let deps = vec![intern(&f.left), intern(&f.right)];
    watch_paths(
      &watcher,
      &rec,
      dirs,
      deps.clone(),
      vec![],
      SystemTime::now(),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    while rx.try_recv().is_ok() {}

    watcher.pause().expect("pause");
    let build_start = SystemTime::now();
    tokio::time::sleep(Duration::from_millis(60)).await;
    point_symlink(&f.root, &f.left, f.target_b(dirs), true);
    point_symlink(&f.root, &f.right, f.target_a(dirs), true);
    tokio::time::sleep(Duration::from_millis(150)).await;
    let _ = watcher.take_aggregated();
    rec.clear_raw();
    while rx.try_recv().is_ok() {}

    gate_armed.store(true, Ordering::SeqCst);
    let watcher_bg = Arc::clone(&watcher);
    let rec_bg = rec.clone();
    let watch_task = tokio::spawn(async move {
      watch_paths(&watcher_bg, &rec_bg, dirs, vec![], vec![], build_start).await;
    });

    timeout(Duration::from_secs(5), gate_entered.notified())
      .await
      .expect("async watch batch entered ignored gate");
    fs::write(&f.file_a, "mid-batch-edit-a").expect("edit a during async rebind");
    tokio::time::sleep(Duration::from_millis(250)).await;
    gate_release.notify_waiters();
    watch_task.await.expect("watch task joined");

    let (changed, deleted) = next_batch(&mut rx, "mid-batch edit on A").await;
    assert!(
      changed.contains(f.right.as_str())
        && !changed.contains(f.left.as_str())
        && deleted.is_empty(),
      "expected only right changed (dirs={dirs}): changed={changed:?}, deleted={deleted:?}"
    );

    watch_paths(&watcher, &rec, dirs, vec![], deps, SystemTime::now()).await;
    assert_eq!(watcher.index_sizes(), (0, 0));
    watcher.close().await.expect("close");
  }
}

#[tokio::test]
async fn circular_symlink_watch_order_and_deletion_report_removed() {
  for (use_async, order) in [(false, 0usize), (false, 1), (true, 0)] {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("root").assert_utf8();
    let src = root.join("src");
    fs::create_dir(&src).expect("mkdir src");
    let link_a = src.join("a");
    let link_b = src.join("b");
    symlink("b", &link_a).expect("symlink a -> b");
    symlink("a", &link_b).expect("symlink b -> a");
    age_symlink(&link_a);
    age_symlink(&link_b);
    age_path(&src);
    let child_ax = link_a.join("x");
    #[cfg(target_os = "macos")]
    tokio::time::sleep(Duration::from_millis(500)).await;

    let files: Vec<InternedPath> = if order == 0 {
      vec![intern(&link_a), intern(&child_ax)]
    } else {
      vec![intern(&child_ax), intern(&link_a)]
    };

    let watcher = make_watcher(async_noop_ignored(use_async));
    let (rec, mut rx) = Recorder::new();
    watch_paths(
      &watcher,
      &rec,
      false,
      files.clone(),
      vec![],
      SystemTime::now(),
    )
    .await;

    let (changed, deleted) = next_batch(&mut rx, "initial cycle batch").await;
    assert!(changed.is_empty() && deleted.contains(child_ax.as_str()));
    assert!(
      timeout(Duration::from_millis(250), rx.recv())
        .await
        .is_err()
    );

    rec.clear_raw();
    fs::remove_file(&link_a).expect("unlink a");
    let (changed, deleted) = next_batch(&mut rx, "deletion batch").await;
    let expected_deleted: FxHashSet<String> = files.iter().map(|p| p.to_string()).collect();
    assert!(changed.is_empty() && deleted == expected_deleted);
    assert!(
      timeout(Duration::from_millis(250), rx.recv())
        .await
        .is_err()
    );

    watch_paths(&watcher, &rec, false, vec![], files, SystemTime::now()).await;
    assert_eq!(watcher.index_sizes(), (0, 0));
    watcher.close().await.expect("close");
  }
}
