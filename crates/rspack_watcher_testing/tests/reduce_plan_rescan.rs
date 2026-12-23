use std::fs;

use rspack_paths::{AssertUtf8, InternedPath};
use rspack_watcher::testing::{
  NativeReducePlanProbe, WatchPlanTraceOp, detect_transitioned_rescan_dirs,
  detect_transitioned_rescan_dirs_with_reinstalled, run_apply_watch_plan_trace,
  run_apply_watch_plan_trace_with_reinstall,
};

fn ip(s: &str) -> InternedPath {
  InternedPath::from(s)
}

#[test]
fn watch_coverage_transition_detects_fold_and_unfold_without_false_rescans() {
  // 1. Adding a brand-new dir without folding existing dirs emits zero rescans.
  let no_transition = detect_transitioned_rescan_dirs(
    vec![ip("/repo/src/a"), ip("/repo/src/b")],
    vec![(ip("/repo/src/a"), false)],
    vec![(ip("/repo/src/a"), false), (ip("/repo/src/b"), false)],
  );
  assert!(
    no_transition.is_empty(),
    "plain incremental add must not trigger rescans: {no_transition:?}"
  );

  // 2. Folding `/repo/src/a` and `/repo/src/b` into `/repo/src (Recursive)`
  //    rescans only those two existing dirs — not unrelated `/repo/other/x`
  //    and not newly acquired `/repo/src/c`.
  let on_fold = detect_transitioned_rescan_dirs(
    vec![
      ip("/repo/src/a"),
      ip("/repo/src/b"),
      ip("/repo/src/c"),
      ip("/repo/other/x"),
    ],
    vec![
      (ip("/repo/src/a"), false),
      (ip("/repo/src/b"), false),
      (ip("/repo/other/x"), false),
    ],
    vec![(ip("/repo/src"), true), (ip("/repo/other/x"), false)],
  );
  assert_eq!(on_fold, vec![ip("/repo/src/a"), ip("/repo/src/b")]);

  // 3. Narrowing `/repo/src (Recursive)` back to `/repo/src/a (NonRecursive)`.
  let on_unfold = detect_transitioned_rescan_dirs(
    vec![ip("/repo/src/a")],
    vec![(ip("/repo/src"), true)],
    vec![(ip("/repo/src/a"), false)],
  );
  assert_eq!(on_unfold, vec![ip("/repo/src/a")]);

  // 4. Reinstalling a replaced recursive root rescans all surviving members under it.
  let on_reinstall = detect_transitioned_rescan_dirs_with_reinstalled(
    vec![ip("/repo/src/a"), ip("/repo/src/b"), ip("/repo/other/x")],
    vec![(ip("/repo/src"), true), (ip("/repo/other/x"), false)],
    vec![(ip("/repo/src"), true), (ip("/repo/other/x"), false)],
    vec![ip("/repo/src")],
  );
  assert_eq!(on_reinstall, vec![ip("/repo/src/a"), ip("/repo/src/b")]);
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
  assert!(
    probe.drain_rescan_dirs().is_empty(),
    "initial flush must not emit RescanDirs"
  );

  // Adding d2 stays within limit 3: no fold, no rescan.
  let h2 = probe.acquire(&InternedPath::from(&subdirs[1]));
  probe.flush_plan().expect("flush second without fold");
  assert!(
    probe.drain_rescan_dirs().is_empty(),
    "non-folding add must not emit RescanDirs"
  );

  // Adding d3 & d4 exceeds limit 3 and folds into `group (Recursive)`: d1 & d2 transition.
  let h3 = probe.acquire(&InternedPath::from(&subdirs[2]));
  let h4 = probe.acquire(&InternedPath::from(&subdirs[3]));
  probe.flush_plan().expect("flush fold");
  let on_fold = probe.drain_rescan_dirs();
  assert!(
    on_fold.contains(&h1) && on_fold.contains(&h2),
    "existing dirs folded into recursive root must emit RescanDirs, got {on_fold:?}"
  );
  assert!(
    !on_fold.contains(&h3) && !on_fold.contains(&h4),
    "newly acquired dirs must not emit redundant RescanDirs, got {on_fold:?}"
  );

  // Releasing d2, d3, d4 keeps `group (Recursive)` covering `d1` (no 1-member
  // narrowing), so `d1` stays covered with zero transitions and zero rescans.
  probe.release(h2);
  probe.release(h3);
  probe.release(h4);
  probe.flush_plan().expect("flush keep recursive");
  assert!(
    probe.drain_rescan_dirs().is_empty(),
    "retaining recursive root for last member must not emit RescanDirs"
  );
  probe.close();
}

#[test]
fn apply_watch_plan_phase1_failure_retains_covering_sub_recursive_and_reinstalls_replaced() {
  // Phase 1 failure on `/repo (Recursive)` must retain active `/repo/pkg (Recursive)`
  // instead of exploding `/repo/pkg/a` and `/repo/pkg/b` into individual handles.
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

  // Replaced recursive root in `reinstall_paths` must re-issue `Watch` even when
  // active path and mode match desired.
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

  // If reinstalling `/repo/pkg` fails transiently, do not treat the invalidated
  // root as a live covering fallback; fall back to members and keep retrying.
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
}
