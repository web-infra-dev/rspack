use rspack_paths::InternedPath;
use rspack_watcher::testing::{
  WatchPlanTraceOp, reduce_plan_paths, run_apply_watch_plan_trace, run_macos_batch_failure_trace,
  run_macos_batch_single_op_failure_trace,
};

fn ip(s: &str) -> InternedPath {
  InternedPath::from(s)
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

#[test]
fn macos_batch_recursive_failure_runs_stale_unwatches_before_fallback_watches() {
  // Two shrinking Recursive ops: `/a` fails transiently while `/b` stays pending
  // (subsuming `/b/1`, `/b/2`), and `/old` is a genuinely stale NonRecursive watch.
  // Fallback must unwatch `/old` BEFORE installing `/a/2`, while keeping
  // `Unwatch(/b/1)` and `Unwatch(/b/2)` AFTER `Watch(/b, Recursive)`.
  let res = run_macos_batch_single_op_failure_trace(
    vec![
      (ip("/old"), false),
      (ip("/a/1"), false),
      (ip("/b/1"), false),
      (ip("/b/2"), false),
    ],
    vec![ip("/a/1"), ip("/a/2"), ip("/b/1"), ip("/b/2")],
    vec![
      (ip("/a"), true, vec![ip("/a/1"), ip("/a/2")]),
      (ip("/b"), true, vec![ip("/b/1"), ip("/b/2")]),
    ],
    |path, recursive| *path == ip("/a") && recursive,
  );
  assert!(res.retained_fallback);
  assert!(res.stream_running);
  assert!(res.errors.is_empty());

  let pos = |target: WatchPlanTraceOp| {
    res
      .ops
      .iter()
      .position(|op| *op == target)
      .unwrap_or_else(|| panic!("missing {target:?} in {:?}", res.ops))
  };
  let unwatch_old = pos(WatchPlanTraceOp::Unwatch { path: ip("/old") });
  let watch_a2 = pos(WatchPlanTraceOp::Watch {
    path: ip("/a/2"),
    recursive: false,
  });
  let watch_b = pos(WatchPlanTraceOp::Watch {
    path: ip("/b"),
    recursive: true,
  });
  let unwatch_b1 = pos(WatchPlanTraceOp::Unwatch { path: ip("/b/1") });
  let unwatch_b2 = pos(WatchPlanTraceOp::Unwatch { path: ip("/b/2") });

  assert!(
    unwatch_old < watch_a2,
    "stale /old must be unwatched before fallback /a/2: {:?}",
    res.ops
  );
  assert!(
    watch_b < unwatch_b1 && watch_b < unwatch_b2,
    "pending /b Recursive must run before unwatching /b/1 and /b/2: {:?}",
    res.ops
  );
  assert_eq!(
    res.registered,
    vec![(ip("/a/1"), false), (ip("/a/2"), false), (ip("/b"), true)]
  );
}

#[test]
fn macos_batch_recursive_gone_reports_deleted_descendants_despite_covering_watch() {
  // `/repo` is currently Recursive, and desired narrows to `/repo/pkg` Recursive
  // (covering `/repo/pkg/a` and `/repo/pkg/b`). When `/repo/pkg` fails with
  // `PathNotFound` (deleted on disk), descendants must report errors instead of
  // silently keeping `/repo` as a fallback.
  let res = run_macos_batch_failure_trace(
    vec![(ip("/repo"), true)],
    vec![ip("/repo/pkg/a"), ip("/repo/pkg/b")],
    vec![(
      ip("/repo/pkg"),
      true,
      vec![ip("/repo/pkg/a"), ip("/repo/pkg/b")],
    )],
    |path, recursive| (*path == ip("/repo/pkg") && recursive).then_some(true),
  );
  assert!(
    !res.retained_fallback,
    "gone recursive root must not retain fallback: {res:?}"
  );
  assert_eq!(
    res.errors,
    vec![ip("/repo/pkg/a"), ip("/repo/pkg/b")],
    "deleted descendants must report DirError instead of being masked by /repo"
  );
}

#[test]
fn apply_watch_plan_recursive_gone_reports_deleted_member_instead_of_keeping_non_recursive() {
  // Windows `apply_watch_plan`: `/repo/a` is currently NonRecursive; desired
  // folds `/repo` to Recursive, which fails with `gone = true` (`PathNotFound`).
  // `/repo/a` must report `gone = true` instead of being kept as stale NonRecursive.
  let res = run_apply_watch_plan_trace(
    vec![(ip("/repo"), false), (ip("/repo/a"), false)],
    vec![ip("/repo"), ip("/repo/a")],
    vec![(ip("/repo"), true, vec![ip("/repo"), ip("/repo/a")])],
    |path, recursive| (*path == ip("/repo") && recursive).then_some(true),
  );
  assert_eq!(
    res.errors,
    vec![(ip("/repo"), true), (ip("/repo/a"), true)],
    "both /repo and deleted descendant /repo/a must report gone = true"
  );
  assert!(
    res.active.is_empty(),
    "deleted watches must be unwatched, got {:?}",
    res.active
  );
}
