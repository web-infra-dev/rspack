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
    WindowsPlanHarness, plan_macos_watch_entries, reduce_plan_paths, route_ancestor_remove_targets,
    run_apply_watch_plan_trace, run_macos_batch_single_op_failure_trace,
    run_macos_batch_with_parents_failure_trace, watcher_counts,
  },
};
use tokio::sync::mpsc;

fn ip(s: &str) -> InternedPath {
  InternedPath::from(s)
}

#[test]
fn reduce_plan_under_limit_keeps_every_path_non_recursive() {
  let planned = reduce_plan_paths(
    vec![ip("/repo/packages/a"), ip("/repo/packages/b")],
    4,
    |_| false,
  );
  assert_eq!(
    planned,
    vec![
      (ip("/repo/packages/a"), false, vec![ip("/repo/packages/a")]),
      (ip("/repo/packages/b"), false, vec![ip("/repo/packages/b")]),
    ]
  );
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
  // Detaching /repo/packages/linked splits /repo/packages so real1 + real2 merge
  // under /repo/packages while /repo/packages/linked/sub stays isolated.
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
}

#[test]
fn reduce_plan_merges_active_parent_with_active_children() {
  let planned = reduce_plan_paths(
    vec![
      ip("/repo/pkg"),
      ip("/repo/pkg/a"),
      ip("/repo/pkg/b"),
      ip("/repo/other"),
    ],
    2,
    |_| false,
  );
  assert_eq!(
    planned,
    vec![
      (ip("/repo/other"), false, vec![ip("/repo/other")]),
      (
        ip("/repo/pkg"),
        true,
        vec![ip("/repo/pkg"), ip("/repo/pkg/a"), ip("/repo/pkg/b")],
      ),
    ]
  );
}

#[tokio::test]
async fn native_event_source_reduce_plan_merges_routes_and_unmerges() {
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
    fs::write(dir.join("index.js"), "v0").expect("write initial");
    subdirs.push(dir);
  }

  let mut probe = NativeReducePlanProbe::new(2);
  let handles: Vec<_> = subdirs
    .iter()
    .map(|dir| probe.acquire(&InternedPath::from(dir)))
    .collect();
  probe.flush_plan().expect("flush reduced plan");

  let group_interned = InternedPath::from(&group);
  let watched = probe.watched_paths();
  assert!(
    watched.contains(&group_interned),
    "expected merged recursive watch at {group_interned:?}, got {watched:?}"
  );
  for handle in &handles {
    assert!(probe.is_covered_by_recursive(*handle));
  }

  tokio::time::sleep(Duration::from_millis(80)).await;
  fs::write(subdirs[1].join("index.js"), "v1").expect("edit merged subdir file");
  let routed = probe
    .recv_entry_for_dir(handles[1], Duration::from_secs(5))
    .await
    .expect("receive routed event via merged recursive OS watch");
  assert_eq!(routed.0.as_deref(), Some("index.js"));

  for handle in handles.iter().skip(1) {
    probe.release(*handle);
  }
  probe.flush_plan().expect("flush unmerged plan");

  assert!(!probe.is_covered_by_recursive(handles[0]));
  let watched_after = probe.watched_paths();
  assert!(
    watched_after.contains(&InternedPath::from(&subdirs[0])),
    "expected non-recursive watch restored at {:?}, got {watched_after:?}",
    subdirs[0]
  );
  probe.close();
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
fn apply_watch_plan_installs_children_before_downgrading_recursive_ancestor() {
  let res = run_apply_watch_plan_trace(
    vec![(ip("/repo"), true)],
    vec![ip("/repo"), ip("/repo/a"), ip("/repo/b")],
    vec![
      (ip("/repo"), false, vec![ip("/repo")]),
      (ip("/repo/a"), false, vec![ip("/repo/a")]),
      (ip("/repo/b"), false, vec![ip("/repo/b")]),
    ],
    |_, _| None,
  );
  assert!(res.errors.is_empty(), "unexpected errors: {:?}", res.errors);
  assert!(!res.retained_fallback);
  let pos_a = res
    .ops
    .iter()
    .position(|op| {
      *op
        == WatchPlanTraceOp::Watch {
          path: ip("/repo/a"),
          recursive: false,
        }
    })
    .expect("expected /repo/a watch");
  let pos_b = res
    .ops
    .iter()
    .position(|op| {
      *op
        == WatchPlanTraceOp::Watch {
          path: ip("/repo/b"),
          recursive: false,
        }
    })
    .expect("expected /repo/b watch");
  let pos_repo = res
    .ops
    .iter()
    .position(|op| {
      *op
        == WatchPlanTraceOp::Watch {
          path: ip("/repo"),
          recursive: false,
        }
    })
    .expect("expected /repo downgrade");
  assert!(
    pos_a < pos_repo && pos_b < pos_repo,
    "child watches must be installed before downgrading /repo, got ops: {:?}",
    res.ops
  );
  assert_eq!(
    res.active,
    vec![
      (ip("/repo"), false),
      (ip("/repo/a"), false),
      (ip("/repo/b"), false),
    ]
  );
}

#[test]
fn apply_watch_plan_retains_recursive_ancestor_when_child_unfold_fails() {
  let res = run_apply_watch_plan_trace(
    vec![(ip("/repo"), true)],
    vec![ip("/repo"), ip("/repo/a")],
    vec![
      (ip("/repo"), false, vec![ip("/repo")]),
      (ip("/repo/a"), false, vec![ip("/repo/a")]),
    ],
    |path, recursive| {
      // Transient (non-gone) failure on installing /repo/a NonRecursive.
      if *path == ip("/repo/a") && !recursive {
        Some(false)
      } else {
        None
      }
    },
  );
  assert!(
    res.retained_fallback,
    "expected retained_fallback when child watch fails transiently"
  );
  assert!(
    res.errors.is_empty(),
    "transient child failure covered by recursive ancestor should not emit error: {:?}",
    res.errors
  );
  assert!(
    !res.ops.contains(&WatchPlanTraceOp::Watch {
      path: ip("/repo"),
      recursive: false,
    }),
    "must not downgrade /repo when /repo/a failed transiently: {:?}",
    res.ops
  );
  assert_eq!(res.active, vec![(ip("/repo"), true)]);
}

#[test]
fn macos_stream_start_failure_reports_errors_and_recovers_via_watcher_reset() {
  // Two top-level directories directly under `/` cannot be folded further by `reduce_plan`.
  let mut harness = MacosFlushHarness::new(20);
  harness.add_watch(ip("/alpha"), ip("/alpha"), vec![]);
  harness.add_watch(ip("/beta"), ip("/beta"), vec![]);

  let first = harness.flush(|_| false, |_| Some(MacosBatchFailure::WatchStartFailed));
  assert!(
    !first.stream_running,
    "stream_running must be false after WatchStartFailed"
  );
  assert!(first.retained_fallback);
  assert_eq!(
    first.errors,
    vec![ip("/alpha"), ip("/beta")],
    "irreducible stream start failure must report errors for all watches"
  );

  // Subsequent flush retries by resetting the watcher instead of returning Ok on an empty diff.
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
fn macos_stream_start_failure_at_limit_one_reports_error_instead_of_swallowing() {
  let mut harness = MacosFlushHarness::new(1);
  harness.add_watch(ip("/repo/a"), ip("/repo/a"), vec![]);

  let res = harness.flush(|_| false, |_| Some(MacosBatchFailure::WatchStartFailed));
  assert!(!res.stream_running);
  assert!(res.retained_fallback);
  assert_eq!(res.errors, vec![ip("/repo/a")]);
}

#[test]
fn macos_stream_start_failure_on_foldable_roots_tightens_resets_and_succeeds() {
  let mut harness = MacosFlushHarness::new(20);
  for name in ["d1", "d2", "d3", "d4"] {
    let dir = ip(&format!("/repo/group/{name}"));
    harness.add_watch(dir.clone(), dir, vec![ip("/repo/group")]);
  }

  let res = harness.flush(
    |_| false,
    |op_count| {
      if op_count > 2 {
        Some(MacosBatchFailure::WatchStartFailed)
      } else {
        None
      }
    },
  );
  assert!(res.stream_running);
  assert!(!res.retained_fallback);
  assert!(res.errors.is_empty());
  assert_eq!(res.reset_count, 1);
  assert!(
    res.registered.contains(&(ip("/repo/group"), true)),
    "expected tightened recursive root /repo/group, got {:?}",
    res.registered
  );
}

#[test]
fn macos_plan_preserves_symlink_logical_parent_when_canonical_targets_fold() {
  let mut entries = Vec::new();
  for i in 0..4 {
    let logical = ip(&format!("/workspace/links/pkg_{i}"));
    let canonical = ip(&format!("/store/packages/pkg_{i}"));
    entries.push((
      logical,
      canonical,
      vec![ip("/store/packages"), ip("/workspace/links")],
    ));
  }

  let planned = plan_macos_watch_entries(entries, 3, |_| false);
  assert!(
    planned.contains(&(ip("/store/packages"), true)),
    "expected canonical targets folded to /store/packages (Recursive), got {planned:?}"
  );
  assert!(
    planned.contains(&(ip("/workspace/links"), false)),
    "expected symlink logical parent /workspace/links preserved, got {planned:?}"
  );
  assert!(
    planned.len() <= 3,
    "plan must stay within limit 3, got {planned:?}"
  );
}

#[test]
fn macos_plan_never_exceeds_limit_due_to_irreducible_parent_watches() {
  // 4 top-level dirs cannot fold into `/`, and their logical parents are distinct
  // top-level dirs that also cannot fold into `/`.
  let entries = vec![
    (ip("/l1/a"), ip("/c1"), vec![ip("/l1")]),
    (ip("/l2/a"), ip("/c2"), vec![ip("/l2")]),
    (ip("/l3/a"), ip("/c3"), vec![ip("/l3")]),
    (ip("/l4/a"), ip("/c4"), vec![ip("/l4")]),
  ];

  let planned = plan_macos_watch_entries(entries, 5, |_| false);
  assert!(
    planned.len() <= 5,
    "auxiliary parent_watches must not push plan over limit 5, got {planned:?}"
  );
  for canonical in ["/c1", "/c2", "/c3", "/c4"] {
    assert!(
      planned.contains(&(ip(canonical), false)),
      "real watched dir {canonical} must remain watched, got {planned:?}"
    );
  }
}

#[test]
fn macos_plan_folds_auxiliary_parent_with_single_child_without_overmerging_root() {
  // 12 watched dirs `/workspace/root/p00/child..p11/child` plus their 12 auxiliary
  // parents `/workspace/root/p00..p11` (24 total > limit 20). `reduce_plan` must
  // fold 6 `/workspace/root/pXX` pairs in place into `Recursive` (reaching the 18
  // hysteresis target + `/workspace/root` NonRecursive = 19) rather than skipping
  // empty-value active parents and collapsing all of `/workspace/root`.
  let mut entries = Vec::new();
  for i in 0..12 {
    let parent = ip(&format!("/workspace/root/p{i:02}"));
    let child = ip(&format!("/workspace/root/p{i:02}/child"));
    entries.push((child.clone(), child, vec![parent]));
  }

  let planned = plan_macos_watch_entries(entries, 20, |_| false);
  let recursive_parents = planned
    .iter()
    .filter(|(path, recursive)| {
      *recursive
        && path.as_str().starts_with("/workspace/root/p")
        && !path.as_str().ends_with("/child")
    })
    .count();
  assert!(
    !planned.contains(&(ip("/workspace/root"), true)),
    "must not over-merge /workspace/root to Recursive when pXX can fold in place: {planned:?}"
  );
  assert!(
    !planned.contains(&(ip("/workspace"), false)),
    "must not pull /workspace parent watch when /workspace/root is not Recursive: {planned:?}"
  );
  assert_eq!(
    recursive_parents, 6,
    "expected 6 pXX parents folded in place to hit 18-watch hysteresis target, got {planned:?}"
  );
  assert!(
    planned.len() <= 20,
    "plan must stay within limit 20, got {planned:?}"
  );
}

#[test]
fn route_notify_event_fans_out_ancestor_remove_to_folded_descendants_only() {
  let watched = vec![
    ip("/repo/group/a"),
    ip("/repo/group/mid/b"),
    ip("/repo/group-2/c"),
    ip("/repo/other/d"),
  ];

  let removed = route_ancestor_remove_targets(&watched, ip("/repo/group"), false);
  assert_eq!(
    removed,
    vec![ip("/repo/group/a"), ip("/repo/group/mid/b")],
    "removing folded ancestor /repo/group must notify only strict descendants"
  );

  #[cfg(target_os = "macos")]
  {
    let renamed = route_ancestor_remove_targets(&watched, ip("/repo/group"), true);
    assert_eq!(
      renamed,
      vec![ip("/repo/group/a"), ip("/repo/group/mid/b")],
      "macOS Modify(Name(Any)) on folded ancestor /repo/group must notify strict descendants"
    );
  }
}

#[test]
fn macos_batch_recursive_failure_preserves_covering_ancestor_without_downgrading() {
  // `/repo` is currently Recursive; desired plan splits into `/repo/pkg` (Recursive)
  // and `/repo` (NonRecursive). A transient single-op failure (`origin_present = true`)
  // on `/repo/pkg` must keep `/repo` Recursive instead of executing its downgrade.
  let res = run_macos_batch_single_op_failure_trace(
    vec![(ip("/repo"), true)],
    vec![ip("/repo"), ip("/repo/pkg/a"), ip("/repo/pkg/b")],
    vec![
      (ip("/repo"), false, vec![ip("/repo")]),
      (
        ip("/repo/pkg"),
        true,
        vec![ip("/repo/pkg/a"), ip("/repo/pkg/b")],
      ),
    ],
    |path, recursive| *path == ip("/repo/pkg") && recursive,
  );
  assert!(
    res.retained_fallback,
    "expected retained_fallback = true when keeping covering ancestor"
  );
  assert!(res.stream_running);
  assert!(
    res.errors.is_empty(),
    "transient failure covered by /repo Recursive must not emit errors: {:?}",
    res.errors
  );
  assert!(
    !res.ops.contains(&WatchPlanTraceOp::Watch {
      path: ip("/repo"),
      recursive: false,
    }),
    "must not downgrade /repo after /repo/pkg failed: {:?}",
    res.ops
  );
  assert_eq!(res.registered, vec![(ip("/repo"), true)]);
}

#[test]
fn macos_batch_unfold_child_failure_preserves_covering_ancestor_without_downgrading() {
  // Unfolding `/repo` (Recursive) into `/repo`, `/repo/a`, `/repo/b` (NonRecursive):
  // child watches must run before the `/repo` downgrade so a single-op failure on
  // `/repo/a` cancels the downgrade and keeps `/repo` Recursive.
  let res = run_macos_batch_single_op_failure_trace(
    vec![(ip("/repo"), true)],
    vec![ip("/repo"), ip("/repo/a"), ip("/repo/b")],
    vec![
      (ip("/repo"), false, vec![ip("/repo")]),
      (ip("/repo/a"), false, vec![ip("/repo/a")]),
      (ip("/repo/b"), false, vec![ip("/repo/b")]),
    ],
    |path, recursive| *path == ip("/repo/a") && !recursive,
  );
  assert!(res.retained_fallback);
  assert!(res.stream_running);
  assert!(
    res.errors.is_empty(),
    "transient child failure covered by /repo Recursive must not emit errors: {:?}",
    res.errors
  );
  assert!(
    !res.ops.contains(&WatchPlanTraceOp::Watch {
      path: ip("/repo"),
      recursive: false,
    }),
    "must not downgrade /repo when /repo/a failed: {:?}",
    res.ops
  );
  assert_eq!(
    res.registered,
    vec![(ip("/repo"), true), (ip("/repo/b"), false)]
  );
}

#[test]
fn macos_batch_stale_recursive_root_survives_when_replacement_non_rec_child_fails() {
  // `/repo` is currently Recursive and exits `desired` completely when narrowed
  // to `/repo/pkg/a` (NonRecursive) + auxiliary parent `/repo/pkg` (NonRecursive).
  // `Unwatch /repo` must run AFTER replacement watches so a transient failure on
  // `/repo/pkg/a` keeps `/repo` Recursive with `retained_fallback = true`.
  let res = run_macos_batch_single_op_failure_trace(
    vec![(ip("/repo"), true)],
    vec![ip("/repo/pkg/a")],
    vec![
      (ip("/repo/pkg"), false, vec![]),
      (ip("/repo/pkg/a"), false, vec![ip("/repo/pkg/a")]),
    ],
    |path, recursive| *path == ip("/repo/pkg/a") && !recursive,
  );
  assert!(res.retained_fallback);
  assert!(res.stream_running);
  assert!(
    res.errors.is_empty(),
    "transient child failure covered by stale /repo Recursive must not emit errors: {:?}",
    res.errors
  );
  assert!(
    !res
      .ops
      .contains(&WatchPlanTraceOp::Unwatch { path: ip("/repo") }),
    "must not unwatch /repo before /repo/pkg/a succeeds: {:?}",
    res.ops
  );
  assert_eq!(
    res.registered,
    vec![(ip("/repo"), true), (ip("/repo/pkg"), false)]
  );
}

#[test]
fn macos_batch_stale_recursive_root_survives_when_replacement_sub_recursive_fails() {
  // `/repo` is currently Recursive and exits `desired` when narrowed to a deeper
  // `/repo/pkg` Recursive root. A transient failure on `/repo/pkg` must keep `/repo`
  // Recursive instead of unwatching it first.
  let res = run_macos_batch_single_op_failure_trace(
    vec![(ip("/repo"), true)],
    vec![ip("/repo/pkg/a"), ip("/repo/pkg/b")],
    vec![(
      ip("/repo/pkg"),
      true,
      vec![ip("/repo/pkg/a"), ip("/repo/pkg/b")],
    )],
    |path, recursive| *path == ip("/repo/pkg") && recursive,
  );
  assert!(res.retained_fallback);
  assert!(res.stream_running);
  assert!(
    res.errors.is_empty(),
    "transient sub-recursive failure covered by stale /repo must not emit errors: {:?}",
    res.errors
  );
  assert!(
    !res
      .ops
      .contains(&WatchPlanTraceOp::Unwatch { path: ip("/repo") }),
    "must not unwatch /repo before /repo/pkg succeeds: {:?}",
    res.ops
  );
  assert_eq!(res.registered, vec![(ip("/repo"), true)]);
}

#[test]
fn macos_batch_aux_parent_non_rec_failure_preserves_covering_recursive_root() {
  // `/repo/links/pkg -> /store/pkg`: `/repo` previously had a Recursive watch;
  // after releasing sibling dirs, desired only wants `/repo/links` (auxiliary
  // parent with empty `member_ids`) + `/store/pkg`. A transient failure on
  // `/repo/links` must cancel `Unwatch /repo` and mark `retained_fallback`.
  let res = run_macos_batch_with_parents_failure_trace(
    vec![(ip("/repo"), true), (ip("/store/pkg"), false)],
    vec![(ip("/store/pkg"), vec![ip("/store"), ip("/repo/links")])],
    vec![
      (ip("/store/pkg"), false, vec![ip("/store/pkg")]),
      (ip("/repo/links"), false, vec![]),
    ],
    |path, recursive| *path == ip("/repo/links") && !recursive,
  );
  assert!(res.retained_fallback);
  assert!(res.stream_running);
  assert!(res.errors.is_empty());
  assert!(
    !res
      .ops
      .contains(&WatchPlanTraceOp::Unwatch { path: ip("/repo") }),
    "must not unwatch /repo when auxiliary parent /repo/links failed: {:?}",
    res.ops
  );
  assert_eq!(
    res.registered,
    vec![(ip("/repo"), true), (ip("/store/pkg"), false)]
  );
}

#[test]
fn macos_batch_aux_parent_merged_recursive_failure_preserves_existing_parents() {
  // Two auxiliary parents `/repo/links/a` and `/repo/links/b` are active as
  // NonRecursive watches and get folded into `/repo/links` (Recursive, empty
  // `member_ids`). A transient failure on `/repo/links` must retain both
  // existing NonRecursive parent watches instead of unwatching them.
  let res = run_macos_batch_with_parents_failure_trace(
    vec![
      (ip("/repo/links/a"), false),
      (ip("/repo/links/b"), false),
      (ip("/store"), true),
    ],
    vec![
      (ip("/store/p1"), vec![ip("/store"), ip("/repo/links/a")]),
      (ip("/store/p2"), vec![ip("/store"), ip("/repo/links/b")]),
    ],
    vec![
      (ip("/store"), true, vec![ip("/store/p1"), ip("/store/p2")]),
      (ip("/repo/links"), true, vec![]),
    ],
    |path, recursive| *path == ip("/repo/links") && recursive,
  );
  assert!(res.retained_fallback);
  assert!(res.stream_running);
  assert!(res.errors.is_empty());
  assert!(
    !res.ops.contains(&WatchPlanTraceOp::Unwatch {
      path: ip("/repo/links/a"),
    }) && !res.ops.contains(&WatchPlanTraceOp::Unwatch {
      path: ip("/repo/links/b"),
    }),
    "must keep existing auxiliary parent watches when merged /repo/links fails: {:?}",
    res.ops
  );
  assert_eq!(
    res.registered,
    vec![
      (ip("/repo/links/a"), false),
      (ip("/repo/links/b"), false),
      (ip("/store"), true),
    ]
  );
}

#[test]
fn macos_batch_mixed_real_and_aux_parent_recursive_failure_preserves_aux_parent() {
  // `/repo` (Recursive) merges both real dir `/repo/src` (`member_ids` non-empty)
  // and auxiliary symlink parent `/repo/links` (from `/store/pkg`). A transient
  // failure on `/repo` must install `/repo/src` AND retain `/repo/links` instead
  // of unwatching `/repo/links`.
  let res = run_macos_batch_with_parents_failure_trace(
    vec![
      (ip("/store/pkg"), false),
      (ip("/store"), false),
      (ip("/repo/links"), false),
    ],
    vec![
      (ip("/store/pkg"), vec![ip("/store"), ip("/repo/links")]),
      (ip("/repo/src"), vec![ip("/repo")]),
    ],
    vec![
      (ip("/store/pkg"), false, vec![ip("/store/pkg")]),
      (ip("/store"), false, vec![]),
      (ip("/repo"), true, vec![ip("/repo/src")]),
    ],
    |path, recursive| *path == ip("/repo") && recursive,
  );
  assert!(res.retained_fallback);
  assert!(res.stream_running);
  assert!(res.errors.is_empty());
  assert!(
    !res.ops.contains(&WatchPlanTraceOp::Unwatch {
      path: ip("/repo/links"),
    }),
    "must not unwatch auxiliary parent /repo/links when mixed /repo fails: {:?}",
    res.ops
  );
  assert_eq!(
    res.registered,
    vec![
      (ip("/repo"), false),
      (ip("/repo/links"), false),
      (ip("/repo/src"), false),
      (ip("/store"), false),
      (ip("/store/pkg"), false),
    ]
  );
}

#[test]
fn windows_plan_hysteresis_reuses_recursive_roots_across_limit_boundary() {
  let mut harness = WindowsPlanHarness::new(10);
  // 3 siblings under /repo/g1 + 8 independent dirs = 11 > limit 10.
  for name in ["a", "b", "c"] {
    harness.add(ip(&format!("/repo/g1/{name}")));
  }
  for i in 0..8 {
    harness.add(ip(&format!("/repo/s{i}/leaf")));
  }

  let step1 = harness.plan_step(|_| false);
  assert!(
    step1.contains(&(ip("/repo/g1"), true)),
    "exceeding limit 10 must fold /repo/g1 to Recursive (hysteresis target 9), got {step1:?}"
  );
  assert_eq!(step1.len(), 9);

  // Release 1 independent dir so raw count == 10 (at limit): fast path must reuse
  // `/repo/g1` (Recursive) instead of oscillating back to 10 NonRecursive watches.
  harness.remove(&ip("/repo/s7/leaf"));
  let step2 = harness.plan_step(|_| false);
  assert!(
    step2.contains(&(ip("/repo/g1"), true)),
    "dropping to limit 10 must keep /repo/g1 Recursive (no unfold oscillation), got {step2:?}"
  );
  assert_eq!(step2.len(), 8);

  // Add 2 more dirs (12 raw dirs, 10 OS watches <= limit 10): still stays on fast path.
  harness.add(ip("/repo/s7/leaf"));
  harness.add(ip("/repo/s8/leaf"));
  let step3 = harness.plan_step(|_| false);
  assert!(
    step3.contains(&(ip("/repo/g1"), true)),
    "adding dirs within the 10% hysteresis headroom must reuse /repo/g1 Recursive, got {step3:?}"
  );
  assert_eq!(step3.len(), 10);

  // Release until only 1 member remains under /repo/g1: narrows cleanly to NonRecursive.
  harness.remove(&ip("/repo/g1/b"));
  harness.remove(&ip("/repo/g1/c"));
  let step4 = harness.plan_step(|_| false);
  assert!(
    !step4.contains(&(ip("/repo/g1"), true)) && step4.contains(&(ip("/repo/g1/a"), false)),
    "1-member recursive root must narrow to NonRecursive, got {step4:?}"
  );
}
