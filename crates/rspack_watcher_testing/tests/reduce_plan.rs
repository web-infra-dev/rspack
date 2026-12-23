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
    MacosBatchFailure, MacosFlushHarness, NativeReducePlanProbe, WatchPlanTraceOp,
    WindowsPlanHarness, is_notify_permission_denied_path_gone, reduce_plan_paths,
    run_apply_watch_plan_trace, run_apply_watch_plan_trace_with_reinstall,
    run_macos_flush_failure_trace, watcher_counts,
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
}

#[test]
fn invalidated_non_recursive_watch_is_reinstalled_when_merge_fails() {
  let win = run_apply_watch_plan_trace_with_reinstall(
    vec![(ip("/repo/a"), false)],
    vec![ip("/repo/a"), ip("/repo/b")],
    vec![(ip("/repo"), true, vec![ip("/repo/a"), ip("/repo/b")])],
    vec![ip("/repo/a")],
    |path, recursive| (*path == ip("/repo") && recursive).then_some(false),
  );
  assert!(win.retained_fallback);
  assert!(win.errors.is_empty());
  assert!(win.ops.contains(&WatchPlanTraceOp::Watch {
    path: ip("/repo/a"),
    recursive: false,
  }));
  assert_eq!(
    win.active,
    vec![(ip("/repo/a"), false), (ip("/repo/b"), false)]
  );

  let mac = run_macos_flush_failure_trace(
    vec![(ip("/repo/a"), false)],
    vec![ip("/repo/a"), ip("/repo/b")],
    1,
    true,
    |path, recursive| (*path == ip("/repo") && recursive).then_some(false),
  );
  assert!(mac.retained_fallback);
  assert!(mac.errors.is_empty());
  assert_eq!(mac.reset_count, 1);
  assert!(mac.ops.contains(&WatchPlanTraceOp::Watch {
    path: ip("/repo/a"),
    recursive: false,
  }));
  assert!(!mac.ops.contains(&WatchPlanTraceOp::Unwatch {
    path: ip("/repo/a")
  }));
  assert_eq!(
    mac.registered,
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

  let h2 = probe.acquire(&InternedPath::from(&subdirs[1]));
  probe.flush_plan().expect("flush second without fold");
  assert!(probe.drain_rescan_dirs().is_empty());

  let h3 = probe.acquire(&InternedPath::from(&subdirs[2]));
  let h4 = probe.acquire(&InternedPath::from(&subdirs[3]));
  probe.flush_plan().expect("flush fold");
  let on_fold = probe.drain_rescan_dirs();
  assert!(on_fold.contains(&h1) && on_fold.contains(&h2));
  assert!(!on_fold.contains(&h3) && !on_fold.contains(&h4));

  probe.release(h2);
  probe.release(h3);
  probe.release(h4);
  probe.flush_plan().expect("flush keep recursive");
  assert!(probe.drain_rescan_dirs().is_empty());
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
  let mut harness = MacosFlushHarness::new(20);
  harness.add_watch(ip("/alpha"), ip("/alpha"));
  harness.add_watch(ip("/beta"), ip("/beta"));

  let first = harness.flush(|_| false, |_| Some(MacosBatchFailure::WatchStartFailed));
  assert!(!first.stream_running);
  assert!(first.retained_fallback);
  assert_eq!(first.errors, vec![ip("/alpha"), ip("/beta")]);

  let second = harness.flush(|_| false, |_| None);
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
fn macos_stream_start_failure_on_foldable_roots_tightens_resets_and_succeeds() {
  let mut harness = MacosFlushHarness::new(20);
  for name in ["d1", "d2", "d3", "d4"] {
    let dir = ip(&format!("/repo/group/{name}"));
    harness.add_watch(dir.clone(), dir);
  }

  let res = harness.flush(
    |_| false,
    |op_count| (op_count > 2).then_some(MacosBatchFailure::WatchStartFailed),
  );
  assert!(res.stream_running);
  assert!(!res.retained_fallback);
  assert!(res.errors.is_empty());
  assert_eq!(res.reset_count, 1);
  assert!(res.registered.contains(&(ip("/repo/group"), true)));
}

#[test]
fn macos_rebuild_fallback_non_recursive_failure_does_not_report_healthy_member() {
  let res = run_macos_flush_failure_trace(
    vec![(ip("/repo/a"), false)],
    vec![ip("/repo"), ip("/repo/a")],
    1,
    false,
    |path, _| (*path == ip("/repo")).then_some(false),
  );
  assert!(res.retained_fallback);
  assert!(res.reset_count >= 1);
  assert_eq!(res.errors, vec![ip("/repo")]);
  assert_eq!(res.registered, vec![(ip("/repo/a"), false)]);
}

#[test]
fn macos_rebuild_retains_previous_recursive_ancestor_when_child_watch_fails() {
  // Initial `/repo (Recursive)` covers `/repo/a`; adding `/other/{x,y}` with
  // limit=2 plans `/other (Recursive)` + `/repo/a (NonRecursive)`. When
  // `/repo/a` fails transiently, rebuild restores `/repo (Recursive)` as fallback.
  let res = run_macos_flush_failure_trace(
    vec![(ip("/repo"), true)],
    vec![ip("/repo/a"), ip("/other/x"), ip("/other/y")],
    2,
    false,
    |path, recursive| (*path == ip("/repo/a") && !recursive).then_some(false),
  );
  assert!(res.retained_fallback);
  assert!(res.stream_running);
  assert!(res.errors.is_empty());
  assert_eq!(
    res.registered,
    vec![(ip("/other"), true), (ip("/repo"), true)]
  );

  // If the fallback `/repo (Recursive)` also fails, report `/repo/a` without looping.
  let both_fail = run_macos_flush_failure_trace(
    vec![(ip("/repo"), true)],
    vec![ip("/repo/a"), ip("/other/x"), ip("/other/y")],
    2,
    false,
    |path, _| (*path == ip("/repo/a") || *path == ip("/repo")).then_some(false),
  );
  assert_eq!(both_fail.errors, vec![ip("/repo/a")]);
  assert_eq!(both_fail.registered, vec![(ip("/other"), true)]);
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
