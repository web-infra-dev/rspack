use std::fs;

use super::fixture::Fixture;

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn unreachable_file_link() {
  check_unreachable(Fixture::with_file_link(), "entry.js", "A").await;
}

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn unreachable_parent_link() {
  let f = Fixture::new(&["generated.js"]);
  check_unreachable(f, "generated.js", "missing/../A").await;
}

async fn check_unreachable(f: Fixture, name: &str, destination: &str) {
  let file = format!("current/{name}");
  let b = format!("B/{name}");
  let mut watch = f.watch(&[&file]).await;
  fs::remove_file(f.root.join("A/generated.js")).expect("delete A");
  watch.removed(&file).await;
  f.switch("current", "B");
  watch.changed(&[&file], "switch to B").await;
  f.write(&b, "active");
  watch.changed(&[&file], "edit B").await;

  if name == "entry.js" {
    f.switch("A/entry.js", "missing/../generated.js");
  }
  f.switch("current", destination);
  watch.changed(&[&file], "switch back").await;
  for content in ["generated", "edited"] {
    f.write("A/generated.js", content);
    assert!(!f.root.join(&file).try_exists().expect("check path"));
  }
  f.write(&b, "obsolete");
  watch.quiet().await;
  watch.close().await;
}
