use std::{fs, os::unix::fs::symlink};

use super::fixture::Fixture;

#[tokio::test]
async fn missing_file_returns_as_a_link() {
  let f = Fixture::new(&["entry.js"]);
  f.write("source.js", "initial");
  check_restore(&f, "entry.js", "entry.js", "source.js").await;
}

#[tokio::test]
async fn missing_parent_returns_as_a_link() {
  restore_package("entry.js").await;
}

#[tokio::test]
async fn missing_ancestor_returns_as_a_link() {
  restore_package("dist/entry.js").await;
}

async fn restore_package(file: &str) {
  let name = format!("pkg/{file}");
  // A setup rename can trigger a delayed FSEvents rescan after the scan marker.
  let f = Fixture::new(&[]);
  fs::create_dir(f.root.join("A")).expect("mkdir A");
  for (dir, content) in [("src", "A"), ("B/pkg", "B")] {
    let entry = f.root.join(dir).join(file);
    fs::create_dir_all(entry.parent().expect("parent")).expect("mkdir package");
    fs::write(entry, content).expect("initial file");
  }
  check_restore(&f, &name, "pkg", "src").await;
}

async fn check_restore(f: &Fixture, file: &str, link: &str, target: &str) {
  let entry = format!("A/{link}");
  let destination = format!("../{target}");
  f.switch(&entry, &destination);
  let logical = format!("current/{file}");
  let source = fs::canonicalize(f.root.join(&logical)).expect("resolve source");
  let mut watch = f.watch(&[&logical]).await;
  fs::remove_file(f.root.join(&entry)).expect("unlink");
  watch.removed(&logical).await;
  for dir in ["B", "A"] {
    f.switch("current", dir);
    watch.changed(&[&logical], dir).await;
    watch.refresh().await;
  }
  symlink(destination, f.root.join(entry)).expect("restore link");
  watch.changed(&[&logical], "restore link").await;
  watch.refresh().await;
  for content in ["first edit", "second edit"] {
    fs::write(&source, content).expect("edit source");
    watch.changed(&[&logical], content).await;
  }
  f.write(&format!("B/{file}"), "obsolete");
  watch.quiet().await;
  watch.close().await;
}
