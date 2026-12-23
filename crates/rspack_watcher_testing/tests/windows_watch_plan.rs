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
