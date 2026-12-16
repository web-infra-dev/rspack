mod accuracy;

use std::{
  fs,
  time::{Duration, UNIX_EPOCH},
};

use accuracy::{coarse_file, set_modified};
use notify::{
  Event, EventKind,
  event::{MetadataKind, ModifyKind},
};
use rspack_paths::{AssertUtf8, InternedPath};
use rspack_watcher::{FsEventKind, testing::DirectoryAnalyzer};

// A separate binary keeps the process-wide accuracy pristine.
#[tokio::test]
async fn registered_directory_events_update_accuracy_without_rescanning() {
  let temp = tempfile::tempdir().expect("create fixture");
  let base = temp
    .path()
    .canonicalize()
    .expect("resolve fixture")
    .assert_utf8();
  let round = UNIX_EPOCH + Duration::from_millis(1_700_000_000_000);
  let assert_accuracy = coarse_file(&base, round).await;
  assert_accuracy(2000);

  let parent = InternedPath::from(base.join("parent"));
  let child = InternedPath::from(base.join("parent/child"));
  fs::create_dir_all(&child).expect("create directories");
  let fine = InternedPath::from(base.join("parent/child/fine"));
  fs::write(&fine, "fine").expect("create unobserved file");
  set_modified(&fine, round + Duration::from_millis(1));
  set_modified(&parent, round);
  set_modified(&child, round);
  let mut analyzer = DirectoryAnalyzer::default();
  analyzer
    .update(
      (vec![], vec![]),
      (vec![parent.clone(), child.clone()], vec![]),
      (vec![], vec![]),
    )
    .await
    .expect("register both contexts");

  for (path, offset, expected) in [(&child, 100, 1000), (&parent, 10, 100)] {
    set_modified(path, round + Duration::from_millis(offset));
    analyzer.on_native_event(
      Event::new(EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)))
        .add_path(path.as_std_path().to_path_buf()),
    );
    let events = tokio::time::timeout(Duration::from_secs(5), analyzer.next_events())
      .await
      .expect("report registered directory event");
    assert!(events.contains(&(path.clone(), FsEventKind::Change)));
    assert_accuracy(expected);
  }
}
