#[cfg(unix)]
use std::os::unix::fs::symlink;
use std::{
  fs,
  iter::{empty, once},
  sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
  },
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsEventKind, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
  IgnoredFn, TimeInfoEntries, TimeInfoEntry,
  testing::{ScanHarness, WatchOrderRecorder},
};
use tokio::sync::{Notify, mpsc};

struct Gate {
  released: AtomicBool,
  notify: Notify,
}

impl Gate {
  fn new() -> Arc<Self> {
    Arc::new(Self {
      released: AtomicBool::new(false),
      notify: Notify::new(),
    })
  }

  fn release(&self) {
    self.released.store(true, Ordering::SeqCst);
    self.notify.notify_waiters();
  }

  async fn wait(&self) {
    loop {
      let notified = self.notify.notified();
      tokio::pin!(notified);
      notified.as_mut().enable();
      if self.released.load(Ordering::SeqCst) {
        return;
      }
      notified.await;
    }
  }
}

#[derive(Clone)]
struct Capture(mpsc::UnboundedSender<(String, String)>);

impl EventAggregateHandler for Capture {
  fn on_event_handle(&self, changed: FxHashSet<String>, deleted: FxHashSet<String>) {
    for path in changed {
      let _ = self.0.send(("changed".into(), path));
    }
    for path in deleted {
      let _ = self.0.send(("deleted".into(), path));
    }
  }

  fn on_error(&self, err: rspack_error::Error) {
    let _ = self.0.send(("error".into(), err.to_string()));
  }
}

impl EventHandler for Capture {
  fn on_change(&self, path: String) -> rspack_error::Result<()> {
    let _ = self.0.send(("change".into(), path));
    Ok(())
  }

  fn on_delete(&self, path: String) -> rspack_error::Result<()> {
    let _ = self.0.send(("remove".into(), path));
    Ok(())
  }
}

fn intern(path: impl AsRef<Path>) -> InternedPath {
  InternedPath::from(path.as_ref())
}

fn has_file_entry(entries: &TimeInfoEntries, target: &Path) -> bool {
  entries
    .iter()
    .any(|(path, entry)| Path::new(path) == target && matches!(entry, TimeInfoEntry::Entry { .. }))
}

#[tokio::test]
async fn incremental_scan_early_restart_preserves_queued_initial_mode() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp.path().assert_utf8().to_path_buf();
  let dir = root.join("dir");
  fs::create_dir(&dir).expect("create dir");
  let present = dir.join("a.js");
  let missing = dir.join("missing.js");
  fs::write(&present, "a").expect("write a.js");

  let entered = Gate::new();
  let gate = Gate::new();
  let paused = Arc::new(AtomicBool::new(false));
  let entered_c = Arc::clone(&entered);
  let gate_c = Arc::clone(&gate);
  let target_c = present.clone();

  let ignored = FsWatcherIgnored::Function(Arc::new(move |candidate: String| {
    let pause = Path::new(&candidate) == target_c && !paused.swap(true, Ordering::SeqCst);
    let entered = Arc::clone(&entered_c);
    let gate = Arc::clone(&gate_c);
    Box::pin(async move {
      if pause {
        entered.release();
        gate.wait().await;
      }
      false
    })
  }));

  let harness = Arc::new(ScanHarness::new(ignored, false));
  let dir_p = intern(&dir);
  let missing_p = intern(&missing);
  harness
    .update(
      (vec![missing_p.clone()], vec![]),
      (vec![dir_p.clone()], vec![]),
      (vec![], vec![]),
      SystemTime::now() - Duration::from_secs(10),
    )
    .await
    .expect("register dir and missing.js");

  let h_bg = Arc::clone(&harness);
  let dir_bg = dir_p.clone();
  let incremental_scan = tokio::spawn(async move { h_bg.scan_directory(&dir_bg, false).await });

  tokio::time::timeout(Duration::from_secs(5), entered.wait())
    .await
    .expect("timed out waiting for incremental scan pause");

  let (queued_events, _) = harness.scan_directory(&dir_p, true).await;
  assert!(queued_events.is_empty());
  assert!(
    harness
      .directory_state(&dir_p)
      .expect("dir state")
      .scan_again
  );

  gate.release();
  let (events, _) = tokio::time::timeout(Duration::from_secs(5), incremental_scan)
    .await
    .expect("timed out waiting for restarted scan")
    .expect("scan task panicked");

  assert!(
    events.contains(&(missing_p, FsEventKind::Remove)),
    "expected queued Initial restart to emit missing.js removal, got {events:?}"
  );
  assert!(
    !harness
      .directory_state(&dir_p)
      .expect("dir state after restart")
      .initial_scan
  );
}

#[cfg(unix)]
#[tokio::test]
async fn warm_nested_upgrade_follow_symlinks_attaches_subdirs_and_rescans_symlinks() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();

  // Part A: attach_directory upgrades a warm non-nested directory under follow_symlinks = true.
  let dir = root.join("dir");
  let sub = dir.join("sub");
  let ext_sub = root.join("ext_sub");
  let ext_file_dir = root.join("ext_file_dir");
  fs::create_dir_all(&sub).expect("create dir/sub");
  fs::create_dir_all(&ext_sub).expect("create ext_sub");
  fs::create_dir_all(&ext_file_dir).expect("create ext_file_dir");

  let a_js = dir.join("a.js");
  let b_js = sub.join("b.js");
  let c_js = ext_sub.join("c.js");
  let real_js = ext_file_dir.join("real.js");
  fs::write(&a_js, "a").expect("write a.js");
  fs::write(&b_js, "b").expect("write b.js");
  fs::write(&c_js, "c").expect("write c.js");
  fs::write(&real_js, "real").expect("write real.js");
  symlink(&ext_sub, dir.join("link_sub")).expect("symlink link_sub");
  symlink(&real_js, dir.join("link_file.js")).expect("symlink link_file.js");

  let harness = ScanHarness::new(FsWatcherIgnored::None, true);
  let delta1 = harness
    .update(
      (vec![intern(&a_js)], vec![]),
      (vec![], vec![]),
      (vec![], vec![]),
      SystemTime::now(),
    )
    .await
    .expect("register dir/a.js");
  let _ = harness
    .scan_directory_tree(delta1.dirs_to_scan, true, None)
    .await;

  harness.reset();
  let delta2 = harness
    .update(
      (vec![], vec![]),
      (vec![intern(&dir)], vec![]),
      (vec![], vec![]),
      SystemTime::now(),
    )
    .await
    .expect("promote dir to nested");

  assert_eq!(delta2.dirs_to_scan, vec![intern(&sub)]);
  assert_eq!(delta2.dirs_to_rescan, vec![intern(&dir)]);

  let recorder = WatchOrderRecorder::default();
  let _ = harness
    .scan_directory_tree(delta2.dirs_to_scan, true, Some(&recorder))
    .await;
  let _ = harness
    .scan_directory_tree(delta2.dirs_to_rescan, false, Some(&recorder))
    .await;

  let (files, _) = harness.collect_time_info_entries();
  let link_c_js = dir.join("link_sub/c.js");
  assert!(
    has_file_entry(&files, &b_js),
    "known regular subdir entry must be present: {files:?}"
  );
  assert!(
    has_file_entry(&files, &link_c_js),
    "symlink subdir entry must be discovered by incremental rescan: {files:?}"
  );
  let watched = recorder.watched_dirs();
  assert!(
    watched.contains(&intern(dir.join("link_sub"))),
    "expected WatchOrderRecorder to watch link_sub: {watched:?}"
  );
  assert!(
    watched.contains(&intern(&ext_file_dir)),
    "expected WatchOrderRecorder to watch external file target dir: {watched:?}"
  );

  // Part B: attach_discovered_children + expand_already_scanned via parent context scan.
  let outer = root.join("outer");
  let inner = outer.join("inner");
  let inner_sub = inner.join("sub");
  let inner_ext = root.join("inner_ext");
  fs::create_dir_all(&inner_sub).expect("create outer/inner/sub");
  fs::create_dir_all(&inner_ext).expect("create inner_ext");
  let inner_a = inner.join("a.js");
  let inner_b = inner_sub.join("b.js");
  let inner_c = inner_ext.join("c.js");
  fs::write(&inner_a, "a").expect("write inner/a.js");
  fs::write(&inner_b, "b").expect("write inner/sub/b.js");
  fs::write(&inner_c, "c").expect("write inner_ext/c.js");
  symlink(&inner_ext, inner.join("link_sub")).expect("symlink inner/link_sub");

  let harness_b = ScanHarness::new(FsWatcherIgnored::None, true);
  let d1 = harness_b
    .update(
      (vec![intern(&inner_a)], vec![]),
      (vec![], vec![]),
      (vec![], vec![]),
      SystemTime::now(),
    )
    .await
    .expect("register outer/inner/a.js");
  let _ = harness_b
    .scan_directory_tree(d1.dirs_to_scan, true, None)
    .await;

  harness_b.reset();
  let d2 = harness_b
    .update(
      (vec![], vec![]),
      (vec![intern(&outer)], vec![]),
      (vec![], vec![]),
      SystemTime::now(),
    )
    .await
    .expect("register outer context");
  let _ = harness_b
    .scan_directory_tree(d2.dirs_to_scan, true, None)
    .await;

  let (files_b, _) = harness_b.collect_time_info_entries();
  let inner_link_c = inner.join("link_sub/c.js");
  assert!(
    has_file_entry(&files_b, &inner_b),
    "discovered warm child must attach regular subdir: {files_b:?}"
  );
  assert!(
    has_file_entry(&files_b, &inner_link_c),
    "discovered warm child must rescan symlink subdir: {files_b:?}"
  );
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn concurrent_nested_upgrade_with_follow_symlinks_tracks_regular_and_symlink_subdirs() {
  let tmp = tempfile::tempdir().expect("create tempdir");
  let root = tmp
    .path()
    .canonicalize()
    .expect("canonicalize tempdir")
    .assert_utf8();
  let dir = root.join("dir");
  let old = root.join("old");
  let stage = root.join("stage");
  let ext_sub = root.join("ext_sub");
  let ext_sub_stage = root.join("ext_sub_stage");

  let sub = dir.join("sub");
  let sub_b = sub.join("b.js");
  let sub_after = sub.join("after.js");
  let link_sub = dir.join("link_sub");
  let link_sub_c = link_sub.join("c.js");
  let link_sub_after = link_sub.join("after.js");
  let marker = root.join("marker");

  fs::create_dir_all(&sub).expect("create dir/sub");
  fs::create_dir_all(&ext_sub).expect("create ext_sub");
  fs::write(&sub_b, "b1").expect("write sub/b.js");
  fs::write(ext_sub.join("c.js"), "c1").expect("write ext_sub/c.js");
  fs::write(dir.join("f_0000.js"), "f0").expect("write f_0000.js");
  fs::write(dir.join("trigger.js"), "t0").expect("write trigger.js");
  symlink(&ext_sub, &link_sub).expect("symlink dir/link_sub");

  fs::create_dir_all(stage.join("sub")).expect("create stage/sub");
  fs::create_dir_all(&ext_sub_stage).expect("create ext_sub_stage");
  fs::write(stage.join("sub/b.js"), "b2").expect("write stage/sub/b.js");
  fs::write(ext_sub_stage.join("c.js"), "c2").expect("write ext_sub_stage/c.js");
  fs::write(stage.join("f_0000.js"), "f0_s").expect("write stage/f_0000.js");
  fs::write(stage.join("trigger.js"), "t_s").expect("write stage/trigger.js");
  symlink(&ext_sub_stage, stage.join("link_sub")).expect("symlink stage/link_sub");

  let trigger = dir.join("trigger.js");
  let f0 = intern(dir.join("f_0000.js"));
  let dir_p = intern(&dir);
  let marker_p = intern(&marker);

  let armed = Arc::new(AtomicBool::new(false));
  let entered = Gate::new();
  let gate = Gate::new();
  let entered_once = Arc::new(AtomicBool::new(false));

  let armed_c = Arc::clone(&armed);
  let entered_c = Arc::clone(&entered);
  let gate_c = Arc::clone(&gate);
  let trigger_c = trigger.clone();
  let ignored: IgnoredFn = Arc::new(move |candidate: String| {
    let pause = armed_c.load(Ordering::SeqCst)
      && Path::new(&candidate) == trigger_c
      && !entered_once.swap(true, Ordering::SeqCst);
    let entered = Arc::clone(&entered_c);
    let gate = Arc::clone(&gate_c);
    Box::pin(async move {
      if pause {
        entered.release();
        gate.wait().await;
      }
      false
    })
  });

  let (tx, mut rx) = mpsc::unbounded_channel();
  let capture = Capture(tx);
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      follow_symlinks: true,
      poll_interval: None,
      aggregate_timeout: Some(50),
    },
    FsWatcherIgnored::Function(ignored),
  );

  watcher
    .watch(
      (once(f0.clone()), empty()),
      (empty(), empty()),
      (once(marker_p.clone()), empty()),
      SystemTime::now(),
      Box::new(capture.clone()),
      Box::new(capture.clone()),
    )
    .await;

  armed.store(true, Ordering::SeqCst);
  fs::rename(&dir, &old).expect("move dir to old");
  fs::rename(&stage, &dir).expect("move stage into dir");

  tokio::time::timeout(Duration::from_secs(5), entered.wait())
    .await
    .expect("timed out waiting for recovery scan to hit trigger.js");

  watcher
    .watch(
      (once(f0), empty()),
      (once(dir_p), empty()),
      (once(marker_p), empty()),
      SystemTime::now(),
      Box::new(capture.clone()),
      Box::new(capture),
    )
    .await;

  let (files_before_release, _) = watcher.collect_time_info_entries();
  assert!(
    has_file_entry(&files_before_release, &sub_b),
    "regular known subdir must be attached immediately without waiting for recovery scan: {files_before_release:?}"
  );

  gate.release();

  let link_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  loop {
    let (files, _) = watcher.collect_time_info_entries();
    if has_file_entry(&files, &link_sub_c) {
      break;
    }
    assert!(
      tokio::time::Instant::now() < link_deadline,
      "timed out waiting for symlink subdir entry dir/link_sub/c.js: {files:?}"
    );
    tokio::time::sleep(Duration::from_millis(20)).await;
  }

  fs::write(&sub_after, "after_sub").expect("write dir/sub/after.js");
  fs::write(&link_sub_after, "after_link").expect("write dir/link_sub/after.js");
  fs::write(&marker, "done").expect("write marker");

  let mut saw_sub_after_raw = false;
  let mut saw_link_after_raw = false;
  let mut saw_marker = false;
  let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  while let Ok(Some((kind, path))) = tokio::time::timeout(
    deadline.saturating_duration_since(tokio::time::Instant::now()),
    rx.recv(),
  )
  .await
  {
    assert_ne!(kind, "error", "{path}");
    if kind == "change" {
      if path == sub_after.as_str() {
        saw_sub_after_raw = true;
      } else if path == link_sub_after.as_str() {
        saw_link_after_raw = true;
      } else if path == marker.as_str() {
        saw_marker = true;
      }
      if saw_marker && saw_sub_after_raw && (!cfg!(target_os = "linux") || saw_link_after_raw) {
        break;
      }
    }
  }
  tokio::time::sleep(Duration::from_millis(300)).await;
  while let Ok((kind, path)) = rx.try_recv() {
    assert_ne!(kind, "error", "{path}");
    if kind == "change" {
      if path == sub_after.as_str() {
        saw_sub_after_raw = true;
      } else if path == link_sub_after.as_str() {
        saw_link_after_raw = true;
      }
    }
  }

  let (files, _) = watcher.collect_time_info_entries();
  watcher.close().await.expect("close watcher");

  assert!(
    has_file_entry(&files, &sub_b),
    "missing dir/sub/b.js: {files:?}"
  );
  assert!(
    has_file_entry(&files, &link_sub_c),
    "missing dir/link_sub/c.js: {files:?}"
  );
  assert!(
    has_file_entry(&files, &sub_after),
    "missing dir/sub/after.js: {files:?}"
  );
  assert!(saw_sub_after_raw, "missing raw change for dir/sub/after.js");
  if cfg!(target_os = "linux") {
    assert!(
      has_file_entry(&files, &link_sub_after),
      "missing dir/link_sub/after.js: {files:?}"
    );
    assert!(
      saw_link_after_raw,
      "missing raw change for dir/link_sub/after.js"
    );
  }
}
