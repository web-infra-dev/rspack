use std::fs;

use super::fixture::Fixture;

#[tokio::test]
async fn restoring_a_package_rebinds_its_direct_and_nested_files_only() {
  let names = ["index.js", "lib/dist/index.js", "types/index.d.ts"];
  let f = Fixture::new(&[
    "pkg/index.js",
    "pkg/lib/dist/index.js",
    "pkg/types/index.d.ts",
    "pkg-other/index.js",
  ]);
  fs::rename(f.root.join("A/pkg"), f.root.join("src")).expect("move package");
  f.switch("A/pkg", "../src");
  let logical = names.map(|name| format!("current/pkg/{name}"));
  let files = logical.each_ref().map(String::as_str);
  let sibling = "A/pkg-other/index.js";
  let mut watched = files.to_vec();
  watched.push(sibling);
  let mut watch = f.watch(&watched).await;

  for round in ["first", "second"] {
    f.switch("current", "B");
    watch.changed(&files, "move to B").await;
    watch.refresh().await;
    fs::remove_file(f.root.join("A/pkg")).expect("unlink inactive package");
    f.switch("current", "A");
    watch.changed(&files, "return to absent package").await;
    watch.refresh().await;
    f.switch("A/pkg", "../src");
    watch.changed_eventually(&files, "restore package").await;
    watch.refresh().await;
    for (name, file) in names.into_iter().zip(files) {
      f.write(&format!("src/{name}"), round);
      watch.changed(&[file], name).await;
    }
    f.write(sibling, round);
    watch
      .changed(&[sibling], "unchanged sibling subscription")
      .await;
  }
  watch.close().await;
}
