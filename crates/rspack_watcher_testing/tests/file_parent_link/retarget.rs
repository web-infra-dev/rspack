use rspack_watcher::FsWatcherIgnored;

use super::fixture::Fixture;

#[tokio::test]
async fn shared_parent_keeps_direct_subscribers_and_filters_ignored_targets() {
  let f = Fixture::new(&["pkg/file.js", "pkg/shared.js", "pkg/ignored.js"]);
  let file = "current/pkg/file.js";
  let shared = "current/pkg/shared.js";
  let ignored = "current/pkg/ignored.js";
  let direct = "A/pkg/shared.js";
  let target = f.root.join("B/pkg/ignored.js");
  let filter = FsWatcherIgnored::Path(target.to_string());
  let mut watch = f.watch_with(&[file, shared, ignored, direct], filter).await;

  f.switch("current", "B");
  watch.changed(&[file, shared, ignored], "retarget").await;
  watch.rewatch().await;
  let (times, _) = watch.watcher.collect_time_info_entries();
  assert!(!times.iter().any(|(p, _)| p == target.as_str()));

  for (path, expected) in [
    ("B/pkg/file.js", file),
    ("B/pkg/shared.js", shared),
    (direct, direct),
  ] {
    f.write(path, "edited");
    watch.changed(&[expected], path).await;
  }
  for path in ["A/pkg/file.js", "A/pkg/ignored.js", "B/pkg/ignored.js"] {
    f.write(path, "silent");
  }
  watch.quiet().await;
  watch.close().await;
}

#[tokio::test]
async fn add_and_remove_a_shared_hop_without_changing_the_file() {
  let f = Fixture::new(&["dist/generated.js"]);
  f.switch("stable", "A");
  let current = "current/dist/generated.js";
  let stable = "stable/dist/generated.js";
  let mut watch = f.watch(&[current, stable]).await;
  f.switch("current", "stable");
  watch.changed(&[current], "add hop").await;
  watch.rewatch().await;
  f.switch("stable", "B");
  watch
    .changed(&[current, stable], "both follow stable")
    .await;
  watch.rewatch().await;
  f.switch("current", "B");
  watch.changed(&[current], "drop hop").await;
  watch.rewatch().await;
  f.switch("stable", "A");
  watch.changed(&[stable], "only stable follows A").await;
  watch.rewatch().await;
  f.write("B/dist/generated.js", "edited");
  watch.changed(&[current], "current stays on B").await;
  watch.close().await;
}
