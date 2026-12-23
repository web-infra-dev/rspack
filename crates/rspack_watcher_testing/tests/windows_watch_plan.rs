#![cfg(windows)]

use rspack_paths::InternedPath;
use rspack_watcher::testing::reduce_plan_paths;

fn ip(s: &str) -> InternedPath {
  InternedPath::from(s)
}

#[test]
fn windows_reduce_plan_keeps_separate_drives_distinct() {
  let planned = reduce_plan_paths(
    vec![
      ip(r"C:\global\share\lib\a"),
      ip(r"C:\global\share\lib\b"),
      ip(r"D:\project\src\x"),
      ip(r"D:\project\src\y"),
    ],
    1,
    |_| false,
  );
  assert_eq!(
    planned,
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
}

#[test]
fn windows_reduce_plan_handles_single_entry_per_drive_under_limit_one() {
  let planned = reduce_plan_paths(
    vec![ip(r"C:\global\share\lib"), ip(r"D:\project\src")],
    1,
    |_| false,
  );
  assert_eq!(
    planned,
    vec![
      (
        ip(r"C:\global\share\lib"),
        false,
        vec![ip(r"C:\global\share\lib")],
      ),
      (ip(r"D:\project\src"), false, vec![ip(r"D:\project\src")]),
    ]
  );
}

#[test]
fn windows_reduce_plan_never_watches_drive_root_for_top_level_dirs() {
  let planned = reduce_plan_paths(
    vec![
      ip(r"C:\global\a"),
      ip(r"C:\global\b"),
      ip(r"C:\work\x"),
      ip(r"C:\work\y"),
    ],
    1,
    |_| false,
  );
  assert_eq!(
    planned,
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
        .any(|(root, recursive, _)| *root == ip(ancestor) && !*recursive),
      "expected ancestor {ancestor} to stay NonRecursive, got {planned:?}"
    );
  }
  let src = planned
    .iter()
    .find(|(root, _, _)| *root == ip(r"C:\a\b\c\d\e\f\g\src"))
    .expect("expected src to be folded");
  assert!(src.1, "expected src to be Recursive");
  assert_eq!(src.2.len(), 20);
}
