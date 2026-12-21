#![cfg(feature = "graph_engine")]

#[test]
fn parent_watch_failure_does_not_bump_refcount() {
  rspack_watcher::testing::verify_parent_watch_failure_does_not_bump_refcount();
}

#[test]
fn windows_watch_plan_installs_before_unwatch() {
  rspack_watcher::testing::verify_windows_watch_plan_installs_before_unwatch();
}

#[test]
fn windows_watch_plan_reports_missing_dir_despite_covering_watch() {
  let temp = tempfile::TempDir::new().expect("temp dir");
  let existing = rspack_paths::InternedPath::from(rspack_paths::AssertUtf8::assert_utf8(
    temp.path().to_path_buf(),
  ));
  let missing = rspack_paths::InternedPath::from(rspack_paths::AssertUtf8::assert_utf8(
    temp.path().join("gone"),
  ));
  rspack_watcher::testing::verify_windows_watch_plan_reports_missing_dir_despite_covering_watch(
    &existing, &missing,
  );
}
