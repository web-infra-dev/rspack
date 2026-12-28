use std::{
  fs,
  sync::{Arc, Mutex},
  time::{Duration, SystemTime},
};

use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsWatcher, FsWatcherIgnored, FsWatcherOptions,
  testing::{
    MacosFlushHarness, MacosOpFailure, NativeReducePlanProbe, WatchPlanTraceOp, WindowsPlanHarness,
    is_notify_permission_denied_path_gone, plan_macos_common_root_paths, reduce_plan_paths,
    run_apply_watch_plan_trace, run_apply_watch_plan_trace_with_reinstall, watcher_counts,
  },
};
use tokio::sync::mpsc;

fn ip(s: &str) -> InternedPath {
  InternedPath::from(s)
}

#[test]
fn reduce_plan_merges_tightest_subtree_using_cost_bias() {
  let planned = reduce_plan_paths(
    vec![
      ip("/repo/apps/web/src"),
      ip("/repo/apps/web/test"),
      ip("/repo/apps/web/assets"),
      ip("/repo/packages/core/src"),
    ],
    2,
    |_| false,
  );
  assert_eq!(
    planned,
    vec![
      (
        ip("/repo/apps/web"),
        true,
        vec![
          ip("/repo/apps/web/assets"),
          ip("/repo/apps/web/src"),
          ip("/repo/apps/web/test"),
        ],
      ),
      (
        ip("/repo/packages/core/src"),
        false,
        vec![ip("/repo/packages/core/src")],
      ),
    ]
  );
}

#[test]
fn reduce_plan_never_merges_across_symlinks() {
  let planned = reduce_plan_paths(
    vec![
      ip("/repo/packages/real1/src"),
      ip("/repo/packages/real2/src"),
      ip("/repo/packages/linked/sub"),
    ],
    2,
    |path| path.as_str() == "/repo/packages/linked",
  );
  assert_eq!(
    planned,
    vec![
      (
        ip("/repo/packages"),
        true,
        vec![
          ip("/repo/packages/real1/src"),
          ip("/repo/packages/real2/src"),
        ],
      ),
      (
        ip("/repo/packages/linked/sub"),
        false,
        vec![ip("/repo/packages/linked/sub")],
      ),
    ]
  );

  // Detached symlink must not be promoted to a Recursive root in a later round.
  let detached = reduce_plan_paths(
    vec![
      ip("/repo/linked/a"),
      ip("/repo/linked/b"),
      ip("/repo/other"),
    ],
    1,
    |path| path.as_str() == "/repo/linked",
  );
  assert_eq!(
    detached,
    vec![
      (ip("/repo/linked/a"), false, vec![ip("/repo/linked/a")]),
      (ip("/repo/linked/b"), false, vec![ip("/repo/linked/b")]),
      (ip("/repo/other"), false, vec![ip("/repo/other")]),
    ]
  );
}

#[test]
fn reduce_plan_symlink_detach_does_not_overmerge_inactive_single_child_ancestor() {
  // `/a/0_sym` precedes `/a/z/*` lexicographically, so `/a` gets a lower node
  // index than `/a/z`. After `/a/0_sym` is detached as a symlink, `/a` is left
  // inactive with a single child `/a/z` and must not out-tiebreak `/a/z`.
  let paths = vec![ip("/a/0_sym"), ip("/a/z/1"), ip("/a/z/2"), ip("/a/z/3")];
  let sym = ip("/a/0_sym");
  let planned = reduce_plan_paths(paths, 1, |p| *p == sym);

  assert_eq!(
    planned,
    vec![
      (ip("/a/0_sym"), false, vec![ip("/a/0_sym")]),
      (
        ip("/a/z"),
        true,
        vec![ip("/a/z/1"), ip("/a/z/2"), ip("/a/z/3")],
      ),
    ],
    "detached single-child inactive ancestor /a must not be merged over /a/z"
  );
}

#[derive(Clone, Default)]
struct SmokeRecorder {
  changed: Arc<Mutex<Vec<String>>>,
  notify_tx: Option<mpsc::UnboundedSender<()>>,
}

impl SmokeRecorder {
  fn with_notifier() -> (Self, mpsc::UnboundedReceiver<()>) {
    let (tx, rx) = mpsc::unbounded_channel();
    (
      Self {
        changed: Arc::new(Mutex::new(Vec::new())),
        notify_tx: Some(tx),
      },
      rx,
    )
  }

  fn clear(&self) {
    self.changed.lock().expect("lock changed").clear();
  }

  fn has_changed(&self, path: &Path) -> bool {
    self
      .changed
      .lock()
      .expect("lock changed")
      .iter()
      .any(|item| Path::new(item) == path)
  }
}

impl EventAggregateHandler for SmokeRecorder {
  fn on_event_handle(&self, changed: FxHashSet<String>, _deleted: FxHashSet<String>) {
    self.changed.lock().expect("lock changed").extend(changed);
    if let Some(tx) = &self.notify_tx {
      let _ = tx.send(());
    }
  }
}

impl EventHandler for SmokeRecorder {}

#[tokio::test]
async fn fs_watcher_with_many_dirs_notifies_and_cleans_up() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let mut dirs = Vec::new();
  for i in 0..24 {
    let dir = root.join(format!("mod_{i:02}"));
    fs::create_dir_all(&dir).expect("create module dir");
    let file = dir.join("index.js");
    fs::write(&file, "v0").expect("write file");
    let past = SystemTime::now() - Duration::from_secs(5);
    fs::OpenOptions::new()
      .write(true)
      .open(&file)
      .expect("open file")
      .set_modified(past)
      .expect("set mtime");
    dirs.push(dir);
  }

  let (events, mut rx) = SmokeRecorder::with_notifier();
  let watcher = FsWatcher::new(
    FsWatcherOptions {
      aggregate_timeout: Some(50),
      ..Default::default()
    },
    FsWatcherIgnored::None,
  );
  let dir_interned: Vec<InternedPath> = dirs.iter().map(InternedPath::from).collect();
  watcher
    .watch(
      (Vec::new().into_iter(), Vec::new().into_iter()),
      (dir_interned.clone().into_iter(), Vec::new().into_iter()),
      (Vec::new().into_iter(), Vec::new().into_iter()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;

  tokio::time::sleep(Duration::from_millis(80)).await;
  events.clear();
  let target_dir = &dirs[15];
  fs::write(target_dir.join("index.js"), "v1").expect("edit mod_15");

  let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  while !events.has_changed(target_dir) {
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    assert!(!remaining.is_zero(), "timed out waiting for mod_15 change");
    let _ = tokio::time::timeout(remaining, rx.recv()).await;
  }

  watcher
    .watch(
      (Vec::new().into_iter(), Vec::new().into_iter()),
      (Vec::new().into_iter(), dir_interned.into_iter()),
      (Vec::new().into_iter(), Vec::new().into_iter()),
      SystemTime::now(),
      Box::new(events.clone()),
      Box::new(events.clone()),
    )
    .await;
  watcher.close().await.expect("close watcher");
  assert_eq!(watcher_counts(&watcher), (0, (0, 0)));
}

#[test]
fn apply_watch_plan_installs_children_before_downgrading_and_retains_on_failure() {
  let ok = run_apply_watch_plan_trace(
    vec![(ip("/repo"), true)],
    vec![ip("/repo"), ip("/repo/a"), ip("/repo/b")],
    vec![
      (ip("/repo"), false, vec![ip("/repo")]),
      (ip("/repo/a"), false, vec![ip("/repo/a")]),
      (ip("/repo/b"), false, vec![ip("/repo/b")]),
    ],
    |_, _| None,
  );
  assert!(ok.errors.is_empty());
  assert!(!ok.retained_fallback);
  let pos = |path: &str| {
    ok.ops
      .iter()
      .position(|op| {
        *op
          == WatchPlanTraceOp::Watch {
            path: ip(path),
            recursive: false,
          }
      })
      .expect("expected watch op")
  };
  assert!(pos("/repo/a") < pos("/repo") && pos("/repo/b") < pos("/repo"));
  assert_eq!(
    ok.active,
    vec![
      (ip("/repo"), false),
      (ip("/repo/a"), false),
      (ip("/repo/b"), false),
    ]
  );

  // Transient child failure cancels `/repo` downgrade and keeps `/repo` Recursive.
  let fail = run_apply_watch_plan_trace(
    vec![(ip("/repo"), true)],
    vec![ip("/repo"), ip("/repo/a")],
    vec![
      (ip("/repo"), false, vec![ip("/repo")]),
      (ip("/repo/a"), false, vec![ip("/repo/a")]),
    ],
    |path, recursive| (*path == ip("/repo/a") && !recursive).then_some(false),
  );
  assert!(fail.retained_fallback);
  assert!(fail.errors.is_empty());
  assert!(!fail.ops.contains(&WatchPlanTraceOp::Watch {
    path: ip("/repo"),
    recursive: false,
  }));
  assert_eq!(fail.active, vec![(ip("/repo"), true)]);
}

#[test]
fn apply_watch_plan_phase1_failure_retains_covering_sub_recursive_and_reinstalls_replaced() {
  let res = run_apply_watch_plan_trace(
    vec![(ip("/repo/pkg"), true)],
    vec![ip("/repo/pkg/a"), ip("/repo/pkg/b"), ip("/repo/other/c")],
    vec![(
      ip("/repo"),
      true,
      vec![ip("/repo/pkg/a"), ip("/repo/pkg/b"), ip("/repo/other/c")],
    )],
    |path, recursive| (*path == ip("/repo") && recursive).then_some(false),
  );
  assert!(res.retained_fallback);
  assert!(res.errors.is_empty());
  assert_eq!(
    res.active,
    vec![(ip("/repo/other/c"), false), (ip("/repo/pkg"), true)]
  );

  let reinstall = run_apply_watch_plan_trace_with_reinstall(
    vec![(ip("/repo/pkg"), true)],
    vec![ip("/repo/pkg/a"), ip("/repo/pkg/b")],
    vec![(
      ip("/repo/pkg"),
      true,
      vec![ip("/repo/pkg/a"), ip("/repo/pkg/b")],
    )],
    vec![ip("/repo/pkg")],
    |_, _| None,
  );
  assert!(reinstall.errors.is_empty());
  assert!(reinstall.ops.contains(&WatchPlanTraceOp::Watch {
    path: ip("/repo/pkg"),
    recursive: true,
  }));

  let reinstall_fail = run_apply_watch_plan_trace_with_reinstall(
    vec![(ip("/repo/pkg"), true)],
    vec![ip("/repo/pkg/a"), ip("/repo/pkg/b")],
    vec![(
      ip("/repo/pkg"),
      true,
      vec![ip("/repo/pkg/a"), ip("/repo/pkg/b")],
    )],
    vec![ip("/repo/pkg")],
    |path, recursive| (*path == ip("/repo/pkg") && recursive).then_some(false),
  );
  assert!(reinstall_fail.retained_fallback);
  assert!(reinstall_fail.errors.is_empty());
  assert_eq!(
    reinstall_fail.active,
    vec![(ip("/repo/pkg/a"), false), (ip("/repo/pkg/b"), false)]
  );

  // Phase 3 downgrade failure on an invalidated Recursive root must report
  // the error and drop the dead handle instead of keeping it as active fallback.
  let downgrade_fail = run_apply_watch_plan_trace_with_reinstall(
    vec![(ip("/repo"), true)],
    vec![ip("/repo"), ip("/repo/a")],
    vec![
      (ip("/repo"), false, vec![ip("/repo")]),
      (ip("/repo/a"), false, vec![ip("/repo/a")]),
    ],
    vec![ip("/repo")],
    |path, recursive| (*path == ip("/repo") && !recursive).then_some(false),
  );
  assert!(downgrade_fail.retained_fallback);
  assert_eq!(downgrade_fail.errors, vec![(ip("/repo"), false)]);
  assert_eq!(downgrade_fail.active, vec![(ip("/repo/a"), false)]);
  // Invalidated NonRecursive watch must be reinstalled when merge to Recursive fails.
  let merge_fail = run_apply_watch_plan_trace_with_reinstall(
    vec![(ip("/repo/a"), false)],
    vec![ip("/repo/a"), ip("/repo/b")],
    vec![(ip("/repo"), true, vec![ip("/repo/a"), ip("/repo/b")])],
    vec![ip("/repo/a")],
    |path, recursive| (*path == ip("/repo") && recursive).then_some(false),
  );
  assert!(merge_fail.retained_fallback);
  assert!(merge_fail.errors.is_empty());
  assert!(merge_fail.ops.contains(&WatchPlanTraceOp::Watch {
    path: ip("/repo/a"),
    recursive: false,
  }));
  assert_eq!(
    merge_fail.active,
    vec![(ip("/repo/a"), false), (ip("/repo/b"), false)]
  );
}

#[tokio::test]
async fn native_event_source_emits_rescan_dirs_only_when_watch_coverage_transitions() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let group = root.join("group");
  let mut subdirs = Vec::new();
  for name in ["d1", "d2", "d3", "d4"] {
    let dir = group.join(name);
    fs::create_dir_all(&dir).expect("create subdir");
    subdirs.push(dir);
  }

  let mut probe = NativeReducePlanProbe::new(3);
  let h1 = probe.acquire(&InternedPath::from(&subdirs[0]));
  probe.flush_plan().expect("flush initial");
  assert!(probe.drain_rescan_dirs().is_empty());

  // On macOS common-root folds at 2 dirs (`group`); on Windows reduce_plan folds at >3 dirs.
  let h2 = probe.acquire(&InternedPath::from(&subdirs[1]));
  probe.flush_plan().expect("flush second");
  let after_two = probe.drain_rescan_dirs();

  let h3 = probe.acquire(&InternedPath::from(&subdirs[2]));
  let h4 = probe.acquire(&InternedPath::from(&subdirs[3]));
  probe.flush_plan().expect("flush fold");
  let after_four = probe.drain_rescan_dirs();

  if cfg!(target_os = "windows") {
    assert!(after_two.is_empty());
    assert!(after_four.contains(&h1) && after_four.contains(&h2));
    assert!(!after_four.contains(&h3) && !after_four.contains(&h4));
  } else {
    assert_eq!(after_two, vec![h1]);
    assert!(after_four.is_empty());
  }

  probe.release(h2);
  probe.release(h3);
  probe.release(h4);
  probe.flush_plan().expect("flush keep recursive");
  assert!(probe.drain_rescan_dirs().is_empty());
  probe.close();
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn macos_acquire_and_release_under_active_recursive_watch_skip_dirty_plan() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let group = root.join("group");
  let d1 = group.join("d1");
  let d2 = group.join("d2");
  let d3 = group.join("d3");
  for dir in [&d1, &d2, &d3] {
    fs::create_dir_all(dir).expect("create subdir");
  }
  let broken_link = group.join("broken");
  std::os::unix::fs::symlink(root.join("nonexistent"), &broken_link).expect("create broken link");

  let mut probe = NativeReducePlanProbe::new(3);
  let h1 = probe.acquire(&InternedPath::from(&d1));
  let h2 = probe.acquire(&InternedPath::from(&d2));
  assert!(probe.is_plan_dirty());
  probe.flush_plan().expect("flush fold to group");
  assert!(!probe.is_plan_dirty());
  assert_eq!(probe.watched_paths(), vec![InternedPath::from(&group)]);

  // Acquiring another dir or the recursive root itself stays clean (fast path).
  let h3 = probe.acquire(&InternedPath::from(&d3));
  assert!(!probe.is_plan_dirty());
  let h_root = probe.acquire(&InternedPath::from(&group));
  assert!(!probe.is_plan_dirty());

  // Acquiring a symlink under the recursive root must NOT take the fast path.
  let h_broken = probe.acquire(&InternedPath::from(&broken_link));
  assert!(probe.is_plan_dirty());
  probe.release(h_broken);
  probe.flush_plan().expect("flush after releasing symlink");
  assert!(!probe.is_plan_dirty());

  // Releasing while other members remain under `group` stays clean (fast path).
  probe.release(h3);
  assert!(!probe.is_plan_dirty());
  probe.release(h_root);
  assert!(!probe.is_plan_dirty());
  probe.release(h2);
  assert!(!probe.is_plan_dirty());

  // Releasing the last member under `group` must mark dirty and unwatch `group`.
  probe.release(h1);
  assert!(probe.is_plan_dirty());
  probe.flush_plan().expect("flush unwatch last member");
  assert!(!probe.is_plan_dirty());
  assert!(probe.watched_paths().is_empty());
  probe.close();
}

#[cfg(unix)]
#[test]
fn permission_denied_on_unreadable_parent_is_not_classified_as_dir_gone() {
  use std::os::unix::fs::PermissionsExt;

  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp
    .path()
    .canonicalize()
    .expect("canonical root")
    .assert_utf8();
  let locked_parent = root.join("locked");
  let child = locked_parent.join("sub");
  fs::create_dir_all(&child).expect("create child");
  let regular_file = root.join("file.txt");
  fs::write(&regular_file, "x").expect("write file");

  assert!(is_notify_permission_denied_path_gone(&InternedPath::from(
    root.join("missing")
  )));
  assert!(is_notify_permission_denied_path_gone(&InternedPath::from(
    &regular_file
  )));

  fs::set_permissions(&locked_parent, fs::Permissions::from_mode(0o000)).expect("chmod 000");
  let meta_err = fs::metadata(&child).err().map(|e| e.kind());
  let gone = is_notify_permission_denied_path_gone(&InternedPath::from(&child));
  fs::set_permissions(&locked_parent, fs::Permissions::from_mode(0o755)).expect("restore 755");

  if meta_err == Some(std::io::ErrorKind::PermissionDenied) {
    assert!(!gone);
  }
}

#[test]
fn macos_stream_start_failure_reports_errors_and_recovers_via_watcher_reset() {
  let mut harness = MacosFlushHarness::new();
  harness.add_watch(ip("/alpha"), ip("/alpha"));
  harness.add_watch(ip("/beta"), ip("/beta"));

  let first = harness.flush(|_| false, |_, _| Some(MacosOpFailure::WatchStartFailed));
  assert!(!first.stream_running);
  assert!(first.retained_fallback);
  assert_eq!(first.errors, vec![ip("/alpha"), ip("/beta")]);

  let second = harness.flush(|_| false, |_, _| None);
  assert!(second.stream_running);
  assert!(!second.retained_fallback);
  assert!(second.errors.is_empty());
  assert_eq!(second.reset_count, 1);
  assert_eq!(
    second.registered,
    vec![(ip("/alpha"), false), (ip("/beta"), false)]
  );
}

#[test]
fn macos_common_root_groups_per_top_level_subtree_and_respects_root_and_symlinks() {
  let planned = plan_macos_common_root_paths(
    Vec::new(),
    vec![
      ip("/"),
      ip("/Users/dev/app/src/d1"),
      ip("/Users/dev/app/src/d2"),
      ip("/Users/dev/app/src/d3"),
      ip("/private/tmp/cache/a"),
      ip("/private/tmp/cache/b"),
    ],
    |_| false,
  );
  assert_eq!(
    planned
      .iter()
      .map(|(path, recursive)| (path.as_path(), *recursive))
      .collect::<Vec<_>>(),
    [
      (Path::new("/"), false),
      (Path::new("/Users/dev/app/src"), true),
      (Path::new("/private/tmp/cache"), true),
    ]
  );

  // Symlink between common root and member prevents folding across the symlink.
  let with_symlink = plan_macos_common_root_paths(
    Vec::new(),
    vec![ip("/repo/real/a"), ip("/repo/linked/b")],
    |p| *p == ip("/repo/linked"),
  );
  assert_eq!(
    with_symlink,
    vec![(ip("/repo/linked/b"), false), (ip("/repo/real/a"), false)]
  );
}

#[test]
fn macos_rebuild_fallback_non_recursive_failure_does_not_report_healthy_member() {
  let mut harness = MacosFlushHarness::with_initial_registered(
    vec![(ip("/repo/a"), false)],
    vec![ip("/repo"), ip("/repo/a")],
  );
  let res = harness.flush(
    |_| false,
    |path, _| (*path == ip("/repo")).then_some(MacosOpFailure::TransientWatchError),
  );
  assert!(res.retained_fallback);
  assert!(res.reset_count >= 1);
  assert_eq!(res.errors, vec![ip("/repo")]);
  assert_eq!(res.registered, vec![(ip("/repo/a"), false)]);
}

#[test]
fn windows_plan_hysteresis_reuses_recursive_roots_across_limit_boundary() {
  let mut harness = WindowsPlanHarness::new(10);
  for name in ["a", "b", "c"] {
    harness.add(ip(&format!("/repo/g1/{name}")));
  }
  for i in 0..8 {
    harness.add(ip(&format!("/repo/s{i}/leaf")));
  }

  let step1 = harness.plan_step(|_| false);
  assert!(step1.contains(&(ip("/repo/g1"), true)) && step1.len() == 9);

  harness.remove(&ip("/repo/s7/leaf"));
  let step2 = harness.plan_step(|_| false);
  assert!(step2.contains(&(ip("/repo/g1"), true)) && step2.len() == 8);

  harness.add(ip("/repo/s7/leaf"));
  harness.add(ip("/repo/s8/leaf"));
  let step3 = harness.plan_step(|_| false);
  assert!(step3.contains(&(ip("/repo/g1"), true)) && step3.len() == 10);

  // Retaining the last member keeps `/repo/g1` Recursive (no 1-member narrowing).
  harness.remove(&ip("/repo/g1/b"));
  harness.remove(&ip("/repo/g1/c"));
  let step4 = harness.plan_step(|_| false);
  assert!(step4.contains(&(ip("/repo/g1"), true)));

  // If the active recursive root itself becomes a symlink, it must no longer cover members.
  let step5 = harness.plan_step(|p| *p == ip("/repo/g1"));
  assert!(!step5.contains(&(ip("/repo/g1"), true)) && step5.contains(&(ip("/repo/g1/a"), false)));

  // Removing the last member drops the root completely.
  harness.remove(&ip("/repo/g1/a"));
  let step6 = harness.plan_step(|_| false);
  assert!(!step6.contains(&(ip("/repo/g1"), true)) && !step6.contains(&(ip("/repo/g1/a"), false)));
}

#[cfg(windows)]
#[test]
fn windows_reduce_plan_keeps_drives_and_drive_roots_distinct() {
  assert_eq!(
    reduce_plan_paths(
      vec![
        ip(r"C:\global\share\lib\a"),
        ip(r"C:\global\share\lib\b"),
        ip(r"D:\project\src\x"),
        ip(r"D:\project\src\y"),
      ],
      1,
      |_| false,
    ),
    vec![
      (
        ip(r"C:\global\share\lib"),
        true,
        vec![ip(r"C:\global\share\lib\a"), ip(r"C:\global\share\lib\b")],
      ),
      (
        ip(r"D:\project\src"),
        true,
        vec![ip(r"D:\project\src\x"), ip(r"D:\project\src\y")],
      ),
    ]
  );

  // Never promotes top-level dirs to `C:\`.
  assert_eq!(
    reduce_plan_paths(
      vec![
        ip(r"C:\global\a"),
        ip(r"C:\global\b"),
        ip(r"C:\work\x"),
        ip(r"C:\work\y"),
      ],
      1,
      |_| false,
    ),
    vec![
      (
        ip(r"C:\global"),
        true,
        vec![ip(r"C:\global\a"), ip(r"C:\global\b")],
      ),
      (
        ip(r"C:\work"),
        true,
        vec![ip(r"C:\work\x"), ip(r"C:\work\y")],
      ),
    ]
  );
}

#[cfg(windows)]
#[test]
fn windows_reduce_plan_folds_deep_src_without_promoting_high_level_ancestors() {
  let mut paths = vec![
    ip(r"C:\a"),
    ip(r"C:\a\b"),
    ip(r"C:\a\b\c"),
    ip(r"C:\a\b\c\d"),
    ip(r"C:\a\b\c\d\e"),
    ip(r"C:\a\b\c\d\e\f"),
    ip(r"C:\a\b\c\d\e\f\g"),
  ];
  for i in 1..=20 {
    paths.push(ip(&format!(r"C:\a\b\c\d\e\f\g\src\d{i:02}")));
  }
  let planned = reduce_plan_paths(paths, 18, |_| false);
  assert_eq!(planned.len(), 8);
  for ancestor in [
    r"C:\a",
    r"C:\a\b",
    r"C:\a\b\c",
    r"C:\a\b\c\d",
    r"C:\a\b\c\d\e",
    r"C:\a\b\c\d\e\f",
    r"C:\a\b\c\d\e\f\g",
  ] {
    assert!(
      planned
        .iter()
        .any(|(root, recursive, _)| *root == ip(ancestor) && !*recursive)
    );
  }
  let src = planned
    .iter()
    .find(|(root, _, _)| *root == ip(r"C:\a\b\c\d\e\f\g\src"))
    .expect("expected src to be folded");
  assert!(src.1 && src.2.len() == 20);
}
