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

fn intern(path: &Path) -> InternedPath {
  InternedPath::from(path)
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

    let watcher = FsWatcher::new(
      FsWatcherOptions {
        follow_symlinks: true,
        aggregate_timeout: Some(50),
        ..Default::default()
      },
      FsWatcherIgnored::None,
    );
    let (rec, mut rx) = Recorder::new();
    let watch_diff = |add_files: Vec<InternedPath>,
                      rm_files: Vec<InternedPath>,
                      add_dirs: Vec<InternedPath>,
                      rm_dirs: Vec<InternedPath>| {
      watcher.watch(
        (add_files.into_iter(), rm_files.into_iter()),
        (add_dirs.into_iter(), rm_dirs.into_iter()),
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
      Mode::Keep => {
        watch_diff(vec![intern(&link)], vec![], vec![], vec![]).await;
      }
      Mode::Replace => {
        watch_diff(vec![intern(&link)], vec![intern(&target)], vec![], vec![]).await;
      }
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
    let (changed, deleted) = timeout(Duration::from_secs(5), rx.recv())
      .await
      .expect("delete batch timeout")
      .expect("watcher closed");

    assert!(
      changed.contains(src.as_str()),
      "src must be changed ({mode:?}): changed={changed:?}, deleted={deleted:?}"
    );
    assert_eq!(
      deleted.contains(target.as_str()),
      mode == Mode::Keep,
      "physical target removal mismatch ({mode:?}): deleted={deleted:?}"
    );
    let raw_link = rec.raw_for(&link);
    let expect_deleted = mode == Mode::Gap;
    assert_eq!(
      raw_link.last().copied(),
      Some(if expect_deleted {
        FsEventKind::Remove
      } else {
        FsEventKind::Change
      }),
      "raw event order for link ({mode:?}): {raw_link:?}"
    );
    assert_eq!(
      deleted.contains(link.as_str()),
      expect_deleted,
      "deleted mismatch for link ({mode:?}): changed={changed:?}, deleted={deleted:?}"
    );
    assert_eq!(
      changed.contains(link.as_str()),
      !expect_deleted,
      "changed mismatch for link ({mode:?}): changed={changed:?}, deleted={deleted:?}"
    );

    // Restoring and editing target continues notifying link and src.
    let tmp_file = root.join("tmp.js");
    fs::write(&tmp_file, "restored").expect("write tmp");
    fs::rename(&tmp_file, &target).expect("restore target");
    let (changed, _) = timeout(Duration::from_secs(5), rx.recv())
      .await
      .expect("restore batch timeout")
      .expect("watcher closed");
    assert!(
      changed.contains(link.as_str()) && changed.contains(src.as_str()),
      "restore must notify link and src ({mode:?}): {changed:?}"
    );

    fs::write(&target, "edited").expect("edit restored target");
    let (changed, _) = timeout(Duration::from_secs(5), rx.recv())
      .await
      .expect("edit batch timeout")
      .expect("watcher closed");
    assert!(
      changed.contains(link.as_str()) && changed.contains(src.as_str()),
      "edit must notify link and src ({mode:?}): {changed:?}"
    );

    let rm_files = if mode == Mode::Keep {
      vec![intern(&target), intern(&link)]
    } else {
      vec![intern(&link)]
    };
    watch_diff(vec![], rm_files, vec![], vec![intern(&src)]).await;
    assert_eq!(watcher.index_sizes(), (0, 0));
    watcher.close().await.expect("close");
  }
}

#[tokio::test]
async fn initial_watch_of_dangling_directory_symlink_does_not_invalidate_target_parent() {
  for suffix in ["", "/", "/."] {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("root").assert_utf8();
    let src = root.join("src");
    let pkg = root.join("pkg");
    fs::create_dir(&src).expect("mkdir src");
    fs::create_dir(&pkg).expect("mkdir pkg");
    let target_dir = pkg.join("dir");
    let alias = src.join("alias");
    symlink(format!("{target_dir}{suffix}"), &alias).expect("create dangling dir symlink");
    age_symlink(&alias);
    age_path(&pkg);
    #[cfg(target_os = "macos")]
    tokio::time::sleep(Duration::from_millis(500)).await;

    let watcher = FsWatcher::new(
      FsWatcherOptions {
        follow_symlinks: true,
        aggregate_timeout: Some(50),
        ..Default::default()
      },
      FsWatcherIgnored::None,
    );
    let (rec, mut rx) = Recorder::new();
    watcher
      .watch(
        (std::iter::empty(), std::iter::empty()),
        (
          [intern(&alias), intern(&pkg)].into_iter(),
          std::iter::empty(),
        ),
        (std::iter::empty(), std::iter::empty()),
        SystemTime::now(),
        Box::new(rec.clone()),
        Box::new(rec.clone()),
      )
      .await;

    let (changed, deleted) = timeout(Duration::from_secs(5), rx.recv())
      .await
      .expect("initial dangling dir batch")
      .expect("watcher closed");
    assert!(
      deleted.contains(alias.as_str()),
      "alias must report initial removal ({suffix:?}): changed={changed:?}, deleted={deleted:?}"
    );
    assert!(
      !changed.contains(pkg.as_str()),
      "unchanged target parent pkg must not be invalidated ({suffix:?}): changed={changed:?}"
    );
    let extra = timeout(Duration::from_millis(250), rx.recv()).await;
    assert!(
      extra.is_err(),
      "no extra initial batch ({suffix:?}): {extra:?}"
    );

    fs::create_dir(&target_dir).expect("mkdir pkg/dir");
    let (changed, _) = timeout(Duration::from_secs(5), rx.recv())
      .await
      .expect("mkdir batch")
      .expect("watcher closed");
    assert!(
      changed.contains(alias.as_str()) && changed.contains(pkg.as_str()),
      "mkdir must notify alias and pkg ({suffix:?}): {changed:?}"
    );

    let staged = root.join("staged.js");
    let child = target_dir.join("a.js");
    fs::write(&staged, "v1").expect("write staged");
    fs::rename(&staged, &child).expect("move child into pkg/dir");
    let (changed, _) = timeout(Duration::from_secs(5), rx.recv())
      .await
      .expect("create child batch")
      .expect("watcher closed");
    assert!(
      changed.contains(alias.as_str()) && changed.contains(pkg.as_str()),
      "creating child must notify alias and pkg ({suffix:?}): {changed:?}"
    );

    fs::write(&child, "v2").expect("edit child");
    let (changed, _) = timeout(Duration::from_secs(5), rx.recv())
      .await
      .expect("edit child batch")
      .expect("watcher closed");
    assert!(
      changed.contains(alias.as_str()) && changed.contains(pkg.as_str()),
      "editing child must notify alias and pkg ({suffix:?}): {changed:?}"
    );

    watcher
      .watch(
        (std::iter::empty(), std::iter::empty()),
        (
          std::iter::empty(),
          [intern(&alias), intern(&pkg)].into_iter(),
        ),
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
    TwoLinksFresh,
    Quiet,
  }

  for use_async_ignored in [false, true] {
    for mode in [
      Mode::Keep,
      Mode::Drop,
      Mode::Fresh,
      Mode::TwoLinksFresh,
      Mode::Quiet,
    ] {
      let tmp = tempfile::tempdir().expect("tempdir");
      let root = tmp.path().canonicalize().expect("root").assert_utf8();
      let src = root.join("src");
      let dir_a = root.join("A");
      let dir_b = root.join("B");
      fs::create_dir(&src).expect("mkdir src");
      fs::create_dir(&dir_a).expect("mkdir A");
      fs::create_dir(&dir_b).expect("mkdir B");

      let target_a = dir_a.join("entry.js");
      let target_b = dir_b.join("entry.js");
      let link = src.join("link.js");
      let link2 = src.join("link2.js");
      fs::write(&target_a, "A").expect("write A");
      fs::write(&target_b, "B").expect("write B");
      symlink(&target_a, &link).expect("link -> A");
      if mode == Mode::TwoLinksFresh {
        symlink(&target_a, &link2).expect("link2 -> A");
        age_symlink(&link2);
      }
      age_path(&target_a);
      age_path(&target_b);
      age_symlink(&link);
      #[cfg(target_os = "macos")]
      tokio::time::sleep(Duration::from_millis(500)).await;

      let ignored = if use_async_ignored {
        let f: IgnoredFn = Arc::new(|_| Box::pin(async { false }));
        FsWatcherIgnored::Function(f)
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
      let (rec, mut rx) = Recorder::new();
      let watch_at =
        |add_files: Vec<InternedPath>, rm_files: Vec<InternedPath>, start: SystemTime| {
          watcher.watch(
            (add_files.into_iter(), rm_files.into_iter()),
            (std::iter::empty(), std::iter::empty()),
            (std::iter::empty(), std::iter::empty()),
            start,
            Box::new(rec.clone()),
            Box::new(rec.clone()),
          )
        };

      let initial_files = match mode {
        Mode::Fresh => vec![intern(&link)],
        Mode::TwoLinksFresh => vec![intern(&link), intern(&link2)],
        Mode::Keep | Mode::Drop | Mode::Quiet => vec![intern(&link), intern(&target_b)],
      };
      watch_at(initial_files, vec![], SystemTime::now()).await;
      tokio::time::sleep(Duration::from_millis(200)).await;
      while rx.try_recv().is_ok() {}

      watcher.pause().expect("pause");
      let build_start = SystemTime::now();
      tokio::time::sleep(Duration::from_millis(60)).await;

      let stage = src.join(".staged");
      symlink(&target_b, &stage).expect("stage -> B");
      age_symlink(&stage);
      fs::rename(&stage, &link).expect("retarget link -> B");
      if mode == Mode::TwoLinksFresh {
        symlink(&target_b, &stage).expect("stage2 -> B");
        age_symlink(&stage);
        fs::rename(&stage, &link2).expect("retarget link2 -> B");
      }

      if mode != Mode::Quiet {
        fs::write(&target_b, "B-during-build").expect("edit B during build");
      }
      tokio::time::sleep(Duration::from_millis(200)).await;

      let (pending_changed, _) = watcher.take_aggregated();
      assert_eq!(
        pending_changed.contains(target_b.as_str()),
        matches!(mode, Mode::Keep | Mode::Drop),
        "pending drained B mismatch ({mode:?}, async={use_async_ignored}): {pending_changed:?}"
      );
      assert!(
        !pending_changed.contains(link.as_str()),
        "link must not be in pending ({mode:?}): {pending_changed:?}"
      );
      rec.clear_raw();
      while rx.try_recv().is_ok() {}

      let rm_files = if mode == Mode::Drop {
        vec![intern(&target_b)]
      } else {
        vec![]
      };
      watch_at(vec![], rm_files, build_start).await;

      match mode {
        Mode::Fresh => {
          let (changed, _) = timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("fresh rebind must report B edit")
            .expect("watcher closed");
          assert!(
            changed.contains(link.as_str()),
            "fresh rebind must report link (async={use_async_ignored}): {changed:?}"
          );
        }
        Mode::TwoLinksFresh => {
          let (changed, _) = timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("two fresh rebinds must report B edit")
            .expect("watcher closed");
          assert!(
            changed.contains(link.as_str()) && changed.contains(link2.as_str()),
            "both fresh rebinds must report (async={use_async_ignored}): {changed:?}"
          );
        }
        Mode::Keep | Mode::Drop | Mode::Quiet => {
          let replay = timeout(Duration::from_millis(300), rx.recv()).await;
          assert!(
            replay.is_err(),
            "rebind to consumed/untouched target must stay quiet ({mode:?}, async={use_async_ignored}): {replay:?}"
          );
          assert!(
            rec.raw_for(&link).is_empty(),
            "raw events for link must stay empty ({mode:?}, async={use_async_ignored}): {:?}",
            rec.raw_for(&link)
          );
        }
      }

      // Subsequent edit to B must notify all active subscribers.
      fs::write(&target_b, "B-after").expect("edit B after refresh");
      let (changed, _) = timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("later edit batch")
        .expect("watcher closed");
      assert!(
        changed.contains(link.as_str()),
        "later edit must notify link ({mode:?}, async={use_async_ignored}): {changed:?}"
      );
      if mode == Mode::TwoLinksFresh {
        assert!(
          changed.contains(link2.as_str()),
          "later edit must notify link2 (async={use_async_ignored}): {changed:?}"
        );
      }
      assert_eq!(
        changed.contains(target_b.as_str()),
        matches!(mode, Mode::Keep | Mode::Quiet),
        "later edit B subscription mismatch ({mode:?}): {changed:?}"
      );

      let cleanup_files = match mode {
        Mode::Fresh | Mode::Drop => vec![intern(&link)],
        Mode::TwoLinksFresh => vec![intern(&link), intern(&link2)],
        Mode::Keep | Mode::Quiet => vec![intern(&link), intern(&target_b)],
      };
      watch_at(vec![], cleanup_files, SystemTime::now()).await;
      assert_eq!(watcher.index_sizes(), (0, 0));
      watcher.close().await.expect("close");
    }
  }
}

#[tokio::test]
async fn rebind_directory_symlink_to_already_watched_consumed_dir_stays_quiet() {
  #[derive(Clone, Copy, Debug, PartialEq, Eq)]
  enum Mode {
    Keep,
    Drop,
    Fresh,
  }

  for mode in [Mode::Keep, Mode::Drop, Mode::Fresh] {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().expect("root").assert_utf8();
    let src = root.join("src");
    let dir_a = root.join("A");
    let dir_b = root.join("B");
    fs::create_dir(&src).expect("mkdir src");
    fs::create_dir(&dir_a).expect("mkdir A");
    fs::create_dir(&dir_b).expect("mkdir B");
    let file_b = dir_b.join("entry.js");
    fs::write(&file_b, "B").expect("write B/entry.js");
    let alias = src.join("alias");
    symlink(&dir_a, &alias).expect("alias -> A");
    age_path(&file_b);
    age_path(&dir_a);
    age_path(&dir_b);
    age_symlink(&alias);
    #[cfg(target_os = "macos")]
    tokio::time::sleep(Duration::from_millis(500)).await;

    let watcher = FsWatcher::new(
      FsWatcherOptions {
        follow_symlinks: true,
        aggregate_timeout: Some(50),
        ..Default::default()
      },
      FsWatcherIgnored::None,
    );
    let (rec, mut rx) = Recorder::new();
    let watch_dirs =
      |add_dirs: Vec<InternedPath>, rm_dirs: Vec<InternedPath>, start: SystemTime| {
        watcher.watch(
          (std::iter::empty(), std::iter::empty()),
          (add_dirs.into_iter(), rm_dirs.into_iter()),
          (std::iter::empty(), std::iter::empty()),
          start,
          Box::new(rec.clone()),
          Box::new(rec.clone()),
        )
      };

    let init_dirs = if mode == Mode::Fresh {
      vec![intern(&alias)]
    } else {
      vec![intern(&alias), intern(&dir_b)]
    };
    watch_dirs(init_dirs, vec![], SystemTime::now()).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    while rx.try_recv().is_ok() {}

    watcher.pause().expect("pause");
    let build_start = SystemTime::now();
    tokio::time::sleep(Duration::from_millis(60)).await;

    let stage = src.join(".staged");
    symlink(&dir_b, &stage).expect("stage -> B");
    age_symlink(&stage);
    fs::rename(&stage, &alias).expect("retarget alias -> B");
    fs::write(&file_b, "B-during-build").expect("edit B/entry.js");
    tokio::time::sleep(Duration::from_millis(200)).await;

    let (pending_changed, _) = watcher.take_aggregated();
    assert_eq!(
      pending_changed.contains(dir_b.as_str()),
      mode != Mode::Fresh,
      "pending drained B dir mismatch ({mode:?}): {pending_changed:?}"
    );
    rec.clear_raw();
    while rx.try_recv().is_ok() {}

    let rm_dirs = if mode == Mode::Drop {
      vec![intern(&dir_b)]
    } else {
      vec![]
    };
    watch_dirs(vec![], rm_dirs, build_start).await;

    if mode == Mode::Fresh {
      let (changed, _) = timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("fresh dir rebind must report B edit")
        .expect("watcher closed");
      assert!(
        changed.contains(alias.as_str()),
        "fresh dir rebind must report alias: {changed:?}"
      );
    } else {
      let replay = timeout(Duration::from_millis(300), rx.recv()).await;
      assert!(
        replay.is_err(),
        "dir rebind to consumed target must stay quiet ({mode:?}): {replay:?}"
      );
    }

    fs::write(&file_b, "B-after").expect("edit B/entry.js after refresh");
    let (changed, _) = timeout(Duration::from_secs(5), rx.recv())
      .await
      .expect("later dir edit batch")
      .expect("watcher closed");
    assert!(
      changed.contains(alias.as_str()),
      "later edit must notify alias ({mode:?}): {changed:?}"
    );
    assert_eq!(
      changed.contains(dir_b.as_str()),
      mode == Mode::Keep,
      "later edit dir_b mismatch ({mode:?}): {changed:?}"
    );

    let cleanup = if mode == Mode::Keep {
      vec![intern(&alias), intern(&dir_b)]
    } else {
      vec![intern(&alias)]
    };
    watch_dirs(vec![], cleanup, SystemTime::now()).await;
    assert_eq!(watcher.index_sizes(), (0, 0));
    watcher.close().await.expect("close");
  }
}
