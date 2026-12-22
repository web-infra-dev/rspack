use std::{fs, time::SystemTime};

use super::fixture::Fixture;

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn multiple_missing_children_survive_empty_watch_updates() {
  let names = ["generated.js", "generated.css"];
  let f = Fixture::new(&names);
  let files = ["current/generated.js", "current/generated.css"];
  let mut watch = f.watch(&files).await;
  for (name, file) in names.into_iter().zip(files) {
    fs::remove_file(f.root.join("A").join(name)).expect("delete A file");
    watch.removed(file).await;
  }
  for dir in ["B", "A"] {
    f.switch("current", dir);
    watch.changed(&files, dir).await;
  }
  for (name, file) in names.into_iter().zip(files) {
    let a = format!("A/{name}");
    f.write(&a, "generated");
    watch.changed(&[file], "regenerate A").await;
    watch.subscribe(&[], SystemTime::now(), None).await;
    f.write(&a, "edited");
    watch.changed(&[file], "edit A").await;
    f.write(&format!("B/{name}"), "obsolete");
  }
  watch.quiet().await;
  watch.close().await;
}

enum Output {
  Present,
  Shared,
  MissingFile,
  MissingDirectory,
  DanglingParent,
  DanglingFile,
}

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn direct_subscription_to_b_survives_rollback() {
  compare(Output::Shared, "A").await;
}

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn missing_output() {
  compare(Output::MissingFile, "A").await;
}

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn missing_output_directory() {
  compare(Output::MissingDirectory, "A").await;
}

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn existing_output_through_alias() {
  compare(Output::Present, "stable").await;
}

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn missing_output_through_alias() {
  compare(Output::MissingFile, "stable").await;
}

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn missing_output_directory_through_alias() {
  compare(Output::MissingDirectory, "stable").await;
}

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn dangling_parent_link() {
  compare(Output::DanglingParent, "A").await;
}

#[tokio::test]
#[ignore = "Milestone 2: follow_symlinks"]
async fn dangling_file_link() {
  compare(Output::DanglingFile, "A").await;
}

async fn compare(output: Output, destination: &str) {
  const FILE: &str = "generated.js";
  const DIST: &str = "dist/generated.js";
  let (f, name, target) = match output {
    Output::DanglingFile => (Fixture::with_file_link(), "entry.js", FILE),
    Output::DanglingParent => (Fixture::new(&[FILE]), FILE, FILE),
    _ => (Fixture::new(&[DIST]), DIST, DIST),
  };
  f.switch("stable", "A");
  let logical = format!("current/{name}");
  let a = format!("A/{target}");
  let b = format!("B/{name}");
  let mut subscribed = vec![logical.as_str()];
  if matches!(output, Output::Shared) {
    subscribed.push(&b);
  }
  let mut live = f.watch(&subscribed).await;
  match output {
    Output::Present | Output::Shared => {}
    Output::MissingFile | Output::DanglingFile => {
      fs::remove_file(f.root.join(&a)).expect("remove file")
    }
    Output::MissingDirectory => {
      fs::rename(f.root.join("A/dist"), f.root.join("old")).expect("move dist")
    }
    Output::DanglingParent => fs::rename(f.root.join("A"), f.root.join("old")).expect("move A"),
  }
  let missing = !matches!(output, Output::Present | Output::Shared);
  if missing {
    live.removed(&logical).await;
  }
  f.switch("current", "B");
  live.changed(&[&logical], "switch to B").await;
  f.write(&b, "active");
  live.changed(&subscribed, "edit active B").await;
  f.switch("current", destination);
  live.changed(&[&logical], "switch back").await;

  // Restore dist immediately after the switch without waiting for another initial scan.
  let immediate = matches!(output, Output::MissingDirectory) && destination == "A";
  if immediate {
    fs::create_dir(f.root.join("A/dist")).expect("restore dist");
    f.write(&a, "regenerated");
    live.changed(&[&logical], "immediate regeneration").await;
  }
  let mut fresh = f.watch(&subscribed).await;
  if missing && !immediate {
    fs::create_dir_all(f.root.join(&a).parent().expect("parent")).expect("restore parent");
    f.write(&a, "regenerated");
    live.compare(&mut fresh, &logical, "regenerate A").await;
  }
  f.write(&a, "edited");
  live.compare(&mut fresh, &logical, "edit A").await;
  f.write(&b, "obsolete");
  if matches!(output, Output::Shared) {
    live.compare(&mut fresh, &b, "direct B").await;
  } else {
    tokio::join!(live.quiet(), fresh.quiet());
  }
  if destination == "stable" {
    f.switch("stable", "B");
    live.compare(&mut fresh, &logical, "switch stable").await;
    f.write(&b, "new");
    live.compare(&mut fresh, &logical, "edit B").await;
  }
  live.close().await;
  fresh.close().await;
}
