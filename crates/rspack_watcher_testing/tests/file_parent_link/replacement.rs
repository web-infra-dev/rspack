use std::fs;

use super::fixture::Fixture;

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn directory_link_returns_as_a_regular_directory() {
  let f = Fixture::new(&["pkg/entry.js"]);
  let logical = "current/pkg/entry.js";
  let pkg = f.root.join("A/pkg");
  let backup = f.root.join("old");
  fs::create_dir(f.root.join("src")).expect("mkdir src");
  f.write("src/entry.js", "source");
  let mut watch = f.watch(&[logical]).await;
  fs::rename(&pkg, &backup).expect("move package");
  watch.removed(logical).await;
  f.switch("A/pkg", "../src");
  watch.changed(&[logical], "install linked package").await;
  f.write("src/entry.js", "active");
  watch.changed(&[logical], "edit linked file").await;

  fs::remove_file(&pkg).expect("unlink package");
  watch.removed(logical).await;
  fs::rename(backup, pkg).expect("restore regular package");
  watch.changed(&[logical], "restore regular package").await;
  f.write("A/pkg/entry.js", "edited");
  watch.changed(&[logical], "edit restored file").await;
  f.write("src/entry.js", "obsolete");
  watch.quiet().await;
  watch.close().await;
}

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn restored_tree_contains_a_file_link() {
  let f = Fixture::new(&["pkg/entry.js"]);
  let logical = "current/pkg/entry.js";
  let pkg = f.root.join("A/pkg");
  let backup = f.root.join("old");
  fs::create_dir(f.root.join("src")).expect("mkdir src");
  f.write("src/entry.js", "source");
  f.switch("A/pkg/entry.js", "../../src/entry.js");
  let mut watch = f.watch(&[logical]).await;
  fs::rename(&pkg, &backup).expect("move package");
  watch.removed(logical).await;
  for target in ["B", "A"] {
    f.switch("current", target);
    watch.changed(&[logical], target).await;
  }
  fs::rename(backup, pkg).expect("restore package");
  watch.changed(&[logical], "restore package").await;
  watch.quiet().await;
  for edit in ["first edit", "second edit"] {
    f.write("src/entry.js", edit);
    watch.changed(&[logical], edit).await;
  }
  watch.close().await;
}

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn file_link_returns_as_a_regular_file() {
  let f = Fixture::with_file_link();
  let logical = "current/entry.js";
  let mut watch = f.watch(&[logical]).await;
  fs::remove_file(f.root.join("A/entry.js")).expect("unlink entry");
  watch.removed(logical).await;
  f.write("A/entry.js", "regular");
  watch.changed(&[logical], "restore regular file").await;
  f.write("A/generated.js", "obsolete");
  watch.quiet().await;
  watch.close().await;
}
