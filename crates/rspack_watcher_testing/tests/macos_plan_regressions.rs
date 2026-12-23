use rspack_paths::InternedPath;
use rspack_watcher::testing::{
  plan_macos_watch_entries, run_macos_batch_with_parents_failure_trace,
};

fn ip(s: &str) -> InternedPath {
  InternedPath::from(s)
}

#[test]
fn macos_second_pass_fold_preserves_symlink_logical_parent_covered_in_first_pass() {
  // 19 watched dirs under limit 20:
  // - `/a/x/{1,2}`
  // - `/b/y/{1..4}` where `/b/y/1` is accessed via symlink `/a/x/links/pkg`
  // - `/c/{1..13}`
  // Pass 1 folds `/a/x` (covering `/a/x/links`), but pass 2 may choose a
  // different fold (`/b/y`). Passing all raw `parent_watches` into pass 2
  // ensures `/a/x/links` remains covered (directly or via a recursive ancestor).
  let mut entries = vec![
    (ip("/a/x/1"), ip("/a/x/1"), vec![ip("/a/x")]),
    (ip("/a/x/2"), ip("/a/x/2"), vec![ip("/a/x")]),
    (
      ip("/a/x/links/pkg"),
      ip("/b/y/1"),
      vec![ip("/b/y"), ip("/a/x/links")],
    ),
    (ip("/b/y/2"), ip("/b/y/2"), vec![ip("/b/y")]),
    (ip("/b/y/3"), ip("/b/y/3"), vec![ip("/b/y")]),
    (ip("/b/y/4"), ip("/b/y/4"), vec![ip("/b/y")]),
  ];
  for i in 1..=13 {
    let dir = ip(&format!("/c/{i:02}"));
    entries.push((dir.clone(), dir, vec![ip("/c")]));
  }

  let planned = plan_macos_watch_entries(entries, 20, |_| false);
  assert!(
    planned.len() <= 20,
    "plan must stay within limit 20, got {} entries: {planned:?}",
    planned.len()
  );
  let links_parent = ip("/a/x/links");
  let links_covered = planned.iter().any(|(root, recursive)| {
    *root == links_parent || (*recursive && links_parent.as_path().starts_with(root.as_path()))
  });
  assert!(
    links_covered,
    "symlink logical parent /a/x/links must stay covered after second-pass fold, got {planned:?}"
  );
}

#[test]
fn macos_batch_recursive_failure_falls_back_to_same_path_aux_parent() {
  // `/repo/pkg -> /store/pkg` (logical parent `/repo`) + `/repo/src` (parent `/repo`).
  // On initial install, `Watch("/repo", Recursive)` fails transiently; fallback
  // must schedule both `/repo/src` and `/repo` (NonRecursive) and set `retained_fallback`.
  let res = run_macos_batch_with_parents_failure_trace(
    vec![],
    vec![
      (ip("/store/pkg"), vec![ip("/store"), ip("/repo")]),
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
    res.registered.contains(&(ip("/repo/src"), false)),
    "expected /repo/src NonRecursive fallback, got {:?}",
    res.registered
  );
  assert!(
    res.registered.contains(&(ip("/repo"), false)),
    "expected same-path auxiliary parent /repo NonRecursive fallback, got {:?}",
    res.registered
  );
}
