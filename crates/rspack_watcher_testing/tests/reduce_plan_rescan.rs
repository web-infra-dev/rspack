use std::fs;

use rspack_paths::{AssertUtf8, InternedPath};
use rspack_watcher::testing::{NativeReducePlanProbe, detect_transitioned_rescan_dirs};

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

  // Releasing d2, d3, d4 narrows `group (Recursive)` back to `d1 (NonRecursive)`: d1 transitions.
  probe.release(h2);
  probe.release(h3);
  probe.release(h4);
  probe.flush_plan().expect("flush narrow");
  let on_narrow = probe.drain_rescan_dirs();
  assert_eq!(
    on_narrow,
    vec![h1],
    "narrowed dir must emit RescanDirs when leaving recursive root"
  );
  probe.close();
}
