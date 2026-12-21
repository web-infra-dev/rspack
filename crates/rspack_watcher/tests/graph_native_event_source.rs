#![cfg(all(feature = "graph_engine", feature = "testing"))]

#[test]
fn parent_watch_failure_does_not_bump_refcount() {
  rspack_watcher::testing::verify_parent_watch_failure_does_not_bump_refcount();
}

#[test]
fn windows_watch_plan_installs_before_unwatch() {
  rspack_watcher::testing::verify_windows_watch_plan_installs_before_unwatch();
}
