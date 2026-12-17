#![cfg(unix)]

use std::{fs, os::unix::fs::symlink, process::Command, time::Duration};

use notify::{
  Event, EventKind,
  event::{CreateKind, ModifyKind, RenameMode},
};
use rspack_paths::{AssertUtf8, InternedPath, Utf8Path};
use rspack_watcher::{FsEventKind, testing::DirectoryAnalyzer};
use tokio::time::timeout;

fn create_link(target: &str, path: &Utf8Path) {
  symlink(target, path).expect("create link");
  assert!(
    Command::new("touch")
      .args(["-h", "-t", "200001010000", path.as_str()])
      .status()
      .expect("set link mtime")
      .success()
  );
}

fn rename_event(path: &Utf8Path) -> Event {
  Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Any)))
    .add_path(path.as_std_path().to_owned())
}

#[tokio::test]
async fn delayed_creation_is_ignored_but_same_mtime_retarget_is_reported() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp.path().canonicalize().expect("root").assert_utf8();
  let alias = root.join("alias");
  let entry = root.join("entry");
  for name in ["a", "b"] {
    fs::write(root.join(name), name).expect("target");
  }
  create_link("a", &alias);
  create_link("a", &entry);
  let mut analyzer = DirectoryAnalyzer::with_follow_symlinks(true);
  let paths = vec![InternedPath::from(&alias), InternedPath::from(&entry)];
  analyzer
    .update(
      (paths.clone(), vec![]),
      Default::default(),
      Default::default(),
    )
    .await
    .expect("subscribe");
  for path in &paths {
    analyzer.on_scanned_change(path);
    assert_eq!(
      timeout(Duration::from_secs(5), analyzer.next_events())
        .await
        .expect("scan"),
      [(path.clone(), FsEventKind::Change)]
    );
  }
  create_link("b", &root.join("next"));
  fs::rename(root.join("next"), &entry).expect("retarget entry");
  analyzer.on_native_event(
    Event::new(EventKind::Create(CreateKind::Other)).add_path(alias.into_std_path_buf()),
  );
  analyzer.on_native_event(rename_event(&entry));
  assert_eq!(
    timeout(Duration::from_secs(5), analyzer.next_events())
      .await
      .expect("retarget"),
    [(InternedPath::from(entry), FsEventKind::Change)]
  );
}

#[tokio::test]
async fn rename_of_regular_directory_over_a_parent_link_notifies_its_file() {
  let temp = tempfile::tempdir().expect("tempdir");
  let root = temp.path().canonicalize().expect("root").assert_utf8();
  let link = root.join("current");
  fs::create_dir(root.join("a")).expect("target");
  create_link("a", &link);
  let file = InternedPath::from(link.join("index.js"));
  let mut analyzer = DirectoryAnalyzer::with_follow_symlinks(true);
  analyzer
    .update(
      (vec![file.clone()], vec![]),
      Default::default(),
      Default::default(),
    )
    .await
    .expect("subscribe");
  fs::remove_file(&link).expect("unlink");
  fs::rename(root.join("a"), &link).expect("restore directory");
  analyzer.on_native_event(rename_event(&link));
  assert_eq!(
    timeout(Duration::from_secs(5), analyzer.next_events())
      .await
      .expect("restore"),
    [(file, FsEventKind::Change)]
  );
}
