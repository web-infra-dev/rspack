use std::fs;

use notify::RecursiveMode;
use rspack_paths::{AssertUtf8, InternedPath, Utf8PathBuf};
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::testing::{RootAnalyzer, reduce_plan, reduce_plan_with_symlink_check};

fn root_path() -> Utf8PathBuf {
  #[cfg(windows)]
  {
    Utf8PathBuf::from(r"C:\")
  }
  #[cfg(not(windows))]
  {
    Utf8PathBuf::from("/")
  }
}

fn sorted_paths(paths: Vec<InternedPath>) -> Vec<InternedPath> {
  let mut out = paths;
  out.sort_by(|a, b| a.as_path().cmp(b.as_path()));
  out
}

#[test]
fn reduce_plan_returns_empty_for_empty_input() {
  let result = reduce_plan(Vec::new(), 10);
  assert!(result.is_empty());
}

#[test]
fn reduce_plan_keeps_entries_and_skips_symlink_checks_within_limit() {
  let root = root_path();
  let a = InternedPath::from(root.join("a").join("b"));
  let b = InternedPath::from(root.join("a").join("c"));

  let mut called = 0usize;
  let result = reduce_plan_with_symlink_check(vec![a.clone(), b.clone()], 10, |_| {
    called += 1;
    false
  });

  assert_eq!(called, 0, "must not call is_symlink when count <= limit");
  assert_eq!(sorted_paths(result), sorted_paths(vec![a, b]));
}

#[test]
fn reduce_plan_merges_children_under_common_parent_when_over_limit() {
  let root = root_path();
  let parent = root.join("parent");
  let targets: Vec<InternedPath> = (0..20)
    .map(|i| InternedPath::from(parent.join(format!("child{i}"))))
    .collect();

  let result = reduce_plan(targets, 1);
  assert_eq!(result, vec![InternedPath::from(parent)]);
}

#[test]
fn reduce_plan_merges_partially_without_overmerging_separate_subtrees() {
  let root = root_path();
  let sub1 = root.join("sub1");
  let sub2 = root.join("sub2");
  let targets = vec![
    InternedPath::from(sub1.join("a")),
    InternedPath::from(sub1.join("b")),
    InternedPath::from(sub2.join("a")),
    InternedPath::from(sub2.join("b")),
  ];

  let result = reduce_plan(targets, 2);
  assert_eq!(
    sorted_paths(result),
    sorted_paths(vec![InternedPath::from(sub1), InternedPath::from(sub2)])
  );
}

#[test]
fn reduce_plan_skips_single_child_intermediate_node_and_handles_deep_nesting() {
  let root = root_path();
  let targets = vec![
    InternedPath::from(root.join("r").join("a").join("c")),
    InternedPath::from(root.join("r").join("a").join("d")),
    InternedPath::from(root.join("r").join("b")),
  ];
  let partial = reduce_plan(targets, 2);
  assert_eq!(
    sorted_paths(partial),
    sorted_paths(vec![
      InternedPath::from(root.join("r").join("a")),
      InternedPath::from(root.join("r").join("b")),
    ])
  );

  let deep_parent = root.join("x").join("y").join("z");
  let deep: Vec<InternedPath> = (0..6)
    .map(|i| InternedPath::from(deep_parent.join(format!("f{i}"))))
    .collect();
  assert_eq!(reduce_plan(deep, 1), vec![InternedPath::from(deep_parent)]);
}

#[test]
fn reduce_plan_never_merges_into_filesystem_root() {
  let root = root_path();
  let left = InternedPath::from(root.join("workspace").join("app"));
  let right = InternedPath::from(root.join("tmp").join("external"));

  let result = reduce_plan(vec![left.clone(), right.clone()], 1);
  assert_eq!(
    sorted_paths(result),
    sorted_paths(vec![left, right]),
    "unrelated top-level subtrees must never merge into filesystem root"
  );
}

#[cfg(windows)]
#[test]
fn reduce_plan_keeps_windows_cross_drive_roots_separate() {
  let c_app = InternedPath::from(Utf8PathBuf::from(r"C:\repo\app"));
  let d_pkg = InternedPath::from(Utf8PathBuf::from(r"D:\store\pkg"));

  let result = reduce_plan(vec![c_app.clone(), d_pkg.clone()], 1);
  assert_eq!(sorted_paths(result), sorted_paths(vec![c_app, d_pkg]));
}

#[test]
fn reduce_plan_checks_only_merged_directories_once_each() {
  let root = root_path();
  let targets = vec![
    InternedPath::from(root.join("root").join("a").join("x")),
    InternedPath::from(root.join("root").join("a").join("y")),
    InternedPath::from(root.join("root").join("b").join("z")),
  ];
  let untouched = InternedPath::from(root.join("root").join("b").join("z"));

  let mut checked = Vec::new();
  let result = reduce_plan_with_symlink_check(targets, 2, |target| {
    checked.push(target.clone());
    false
  });

  assert!(result.len() <= 2);
  let unique: FxHashSet<&InternedPath> = checked.iter().collect();
  assert_eq!(
    unique.len(),
    checked.len(),
    "each directory must be checked at most once: {checked:?}"
  );
  assert!(
    !checked.contains(&untouched),
    "unmerged sibling subtree must not be checked: {checked:?}"
  );
}

#[test]
fn reduce_plan_does_not_merge_across_symlinked_directory() {
  let root = root_path();
  let link = InternedPath::from(root.join("base").join("link"));
  let link_x = InternedPath::from(root.join("base").join("link").join("x"));
  let link_y = InternedPath::from(root.join("base").join("link").join("y"));
  let sibling_z = InternedPath::from(root.join("base").join("z"));

  let mut checked = Vec::new();
  let result =
    reduce_plan_with_symlink_check(vec![link_x, link_y, sibling_z.clone()], 1, |target| {
      checked.push(target.clone());
      target == &link
    });

  assert!(checked.contains(&link));
  let unique: FxHashSet<&InternedPath> = checked.iter().collect();
  assert_eq!(unique.len(), checked.len());
  assert_eq!(
    sorted_paths(result),
    sorted_paths(vec![link, sibling_z]),
    "entries below symlink merge into symlink itself without merging above it"
  );
}

#[tokio::test]
async fn root_analyzer_keeps_disjoint_trees_separate_and_reduces_large_subtree() {
  let temp_a = tempfile::tempdir().expect("create tempdir A");
  let temp_b = tempfile::tempdir().expect("create tempdir B");
  let root_a = temp_a.path().canonicalize().expect("canon A").assert_utf8();
  let root_b = temp_b.path().canonicalize().expect("canon B").assert_utf8();

  let packages = root_a.join("packages");
  let mut files = Vec::new();
  for idx in 0..25 {
    let dir = packages.join(format!("pkg-{idx:02}"));
    fs::create_dir_all(&dir).expect("create package dir");
    let file = dir.join("index.js");
    fs::write(&file, "export default 1;").expect("write pkg file");
    files.push(InternedPath::from(file));
  }
  let ext_file = root_b.join("ext.js");
  fs::write(&ext_file, "export default 2;").expect("write ext file");
  files.push(InternedPath::from(ext_file));

  let analyzer = RootAnalyzer::default();
  analyzer
    .update((files, vec![]), (vec![], vec![]), (vec![], vec![]))
    .await
    .expect("update analyzer");

  let patterns = analyzer.analyze();
  assert!(
    patterns
      .iter()
      .all(|(_, mode)| *mode == RecursiveMode::Recursive)
  );
  let roots: Vec<InternedPath> = patterns.into_iter().map(|(path, _)| path).collect();
  assert_eq!(
    sorted_paths(roots),
    sorted_paths(vec![
      InternedPath::from(packages),
      InternedPath::from(root_b)
    ]),
    "25 sibling packages must merge into packages/ while keeping external tree separate"
  );
}

#[tokio::test]
async fn root_analyzer_recovers_after_invalidation_when_missing_dir_appears_or_disappears() {
  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp.path().canonicalize().expect("canon").assert_utf8();
  let missing_dir = root.join("future");

  let analyzer = RootAnalyzer::default();
  analyzer
    .update(
      (vec![], vec![]),
      (vec![InternedPath::from(missing_dir.clone())], vec![]),
      (vec![], vec![]),
    )
    .await
    .expect("initial update");

  assert_eq!(
    analyzer.analyze(),
    vec![(InternedPath::from(root.clone()), RecursiveMode::Recursive)]
  );

  fs::create_dir_all(&missing_dir).expect("create future dir");
  analyzer.invalidate_path(&InternedPath::from(missing_dir.clone()));
  assert_eq!(
    analyzer.analyze(),
    vec![(
      InternedPath::from(missing_dir.clone()),
      RecursiveMode::Recursive
    )]
  );

  fs::remove_dir(&missing_dir).expect("remove future dir");
  analyzer.invalidate_all();
  assert_eq!(
    analyzer.analyze(),
    vec![(InternedPath::from(root), RecursiveMode::Recursive)]
  );
}

#[cfg(unix)]
#[tokio::test]
async fn root_analyzer_follow_symlinks_watches_external_target_and_hop_parent_separately() {
  use std::os::unix::fs::symlink;

  let temp_proj = tempfile::tempdir().expect("create proj tempdir");
  let temp_ext = tempfile::tempdir().expect("create ext tempdir");
  let proj = temp_proj
    .path()
    .canonicalize()
    .expect("canon proj")
    .assert_utf8();
  let ext = temp_ext
    .path()
    .canonicalize()
    .expect("canon ext")
    .assert_utf8();

  let ext_pkg = ext.join("pkg");
  fs::create_dir_all(&ext_pkg).expect("create ext pkg");
  fs::write(ext_pkg.join("index.js"), "ok").expect("write index.js");

  let link_dir = proj.join("linked-pkg");
  symlink(&ext_pkg, &link_dir).expect("symlink linked-pkg -> ext/pkg");

  let analyzer = RootAnalyzer::with_options(true, 20);
  analyzer
    .update(
      (vec![InternedPath::from(link_dir.join("index.js"))], vec![]),
      (vec![], vec![]),
      (vec![], vec![]),
    )
    .await
    .expect("update symlinked file");

  let roots: Vec<InternedPath> = analyzer
    .analyze()
    .into_iter()
    .map(|(path, mode)| {
      assert_eq!(mode, RecursiveMode::Recursive);
      path
    })
    .collect();
  assert_eq!(
    sorted_paths(roots),
    sorted_paths(vec![InternedPath::from(proj), InternedPath::from(ext_pkg)]),
    "follow_symlinks must watch hop parent (proj) and real target dir (ext/pkg) as separate roots"
  );
}

#[cfg(unix)]
#[tokio::test]
async fn root_analyzer_does_not_collapse_directory_across_symlink_boundary() {
  use std::os::unix::fs::symlink;

  let temp = tempfile::tempdir().expect("create tempdir");
  let root = temp.path().canonicalize().expect("canon").assert_utf8();
  let proj = root.join("proj");
  let real_sub = root.join("real_target").join("sub");
  fs::create_dir_all(&proj).expect("create proj");
  fs::create_dir_all(&real_sub).expect("create real_target/sub");

  let link = proj.join("link");
  symlink(root.join("real_target"), &link).expect("symlink proj/link -> real_target");

  let sub_via_link = link.join("sub");
  let analyzer = RootAnalyzer::with_options(false, 20);
  analyzer
    .update(
      (vec![], vec![]),
      (
        vec![
          InternedPath::from(proj.clone()),
          InternedPath::from(sub_via_link.clone()),
        ],
        vec![],
      ),
      (vec![], vec![]),
    )
    .await
    .expect("update dirs");

  let roots: Vec<InternedPath> = analyzer
    .analyze()
    .into_iter()
    .map(|(path, _)| path)
    .collect();
  assert_eq!(
    sorted_paths(roots),
    sorted_paths(vec![
      InternedPath::from(proj),
      InternedPath::from(sub_via_link)
    ]),
    "directory behind a symlink must not be collapsed into its ancestor"
  );
}
