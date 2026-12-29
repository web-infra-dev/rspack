mod accuracy;

use std::{
  fs,
  time::{Duration, SystemTime, UNIX_EPOCH},
};

use accuracy::{coarse_file, set_modified};
use notify::{
  Event, EventKind,
  event::{MetadataKind, ModifyKind},
};
use rspack_paths::{AssertUtf8, InternedPath};
use rspack_watcher::{FsEventKind, testing::DirectoryAnalyzer};

async fn inject_metadata_change(
  analyzer: &mut DirectoryAnalyzer,
  path: &InternedPath,
  mtime: SystemTime,
) {
  set_modified(path, mtime);
  analyzer.on_native_event(
    Event::new(EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)))
      .add_path(path.as_std_path().to_path_buf()),
  );

  // A change to the child also invalidates the parent. Match the source as well.
  let change = (path.clone(), FsEventKind::Change);
  tokio::time::timeout(Duration::from_secs(5), async {
    loop {
      let batch = analyzer.next_event_batch().await;
      if batch.raw.contains(&change) && batch.dependencies.contains(&change) {
        return;
      }
    }
  })
  .await
  .unwrap_or_else(|_| panic!("missing metadata change for {path}"));
}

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

  let parent = InternedPath::from(base.join("parent"));
  let child = InternedPath::from(base.join("parent/child"));
  fs::create_dir_all(&child).expect("create directories");
  // Rescanning the child would discover this file and narrow accuracy to 10 ms.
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
  assert_accuracy(2000);

  inject_metadata_change(&mut analyzer, &child, round + Duration::from_millis(100)).await;
  assert_accuracy(1000);

  inject_metadata_change(&mut analyzer, &parent, round + Duration::from_millis(10)).await;
  assert_accuracy(100);
}
