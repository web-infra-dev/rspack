use std::fs;

use super::fixture::Fixture;

const LOGICAL: &str = "current/pkg/entry.js";
const OLD: &str = "A/pkg/entry.js";

#[tokio::test]
async fn last_link_becomes_a_directory_before_the_file_is_generated() {
  let f = Fixture::new(&["pkg/entry.js"]);
  let mut watch = f.watch(&[LOGICAL]).await;
  fs::remove_file(f.root.join("current")).expect("unlink current");
  watch.removed(LOGICAL).await;
  watch.rewatch().await;
  watch.removed(LOGICAL).await;
  fs::create_dir(f.root.join("current")).expect("restore current");
  watch.quiet().await;
  fs::create_dir(f.root.join("current/pkg")).expect("create pkg");
  for edit in ["generated", "edited"] {
    f.write(LOGICAL, edit);
    watch.changed(&[LOGICAL], edit).await;
  }
  f.write(OLD, "obsolete");
  watch.quiet().await;
  watch.close().await;
}

#[tokio::test]
async fn only_the_direct_subscriber_stays_on_the_old_target() {
  let f = Fixture::new(&["pkg/entry.js"]);
  let mut watch = f.watch(&[LOGICAL, OLD]).await;
  fs::remove_file(f.root.join("current")).expect("unlink current");
  watch.removed(LOGICAL).await;
  watch.rewatch().await;
  watch.removed(LOGICAL).await;
  fs::create_dir_all(f.root.join("current/pkg")).expect("restore empty package");
  watch.quiet().await;
  f.write(OLD, "still watched directly");
  watch.changed(&[OLD], "edit A").await;
  f.write(LOGICAL, "generated");
  watch.changed(&[LOGICAL], "generate entry").await;
  watch.close().await;
}
